/**
 * PHASE 14 — Agent request understanding.
 *
 * Derives advisory metadata about the CURRENT request to improve retrieval
 * focus. It NEVER rewrites, replaces, or paraphrases the user's request: the
 * original text is always what gets delivered to the agent, and this output is
 * only ever metadata that rides alongside it.
 *
 * Deterministic by default. A provider may refine the classification, but its
 * output is untrusted and re-validated here.
 */
import { AI_CONFIDENCE_CEILING } from '../../../../src/domain';
import type { Memory } from '../../../../src/domain';
import type {
  AgentRequestProposal,
  AgentRequestUnderstanding,
  AgentRequestUnderstandingPort,
  AgentTaskType,
} from '../ports';
import { AGENT_TASK_TYPES } from '../ports';
import { isInstructionLike } from './untrustedText';

export const AGENT_REQUEST_PROMPT_VERSION = 'phase14-request-understanding-v1';

export const AGENT_REQUEST_MAX_TECHNOLOGIES = 12;
export const AGENT_REQUEST_MAX_ENTITIES = 12;
export const AGENT_REQUEST_MAX_CONSTRAINTS = 8;

/**
 * Task-type cue words. Deliberately explicit and inspectable: this is a
 * documented, testable heuristic, not a hidden ranking model. An unrecognised
 * request yields `unknown` rather than a confident guess.
 */
const TASK_CUES: ReadonlyArray<readonly [AgentTaskType, RegExp]> = [
  ['debugging', /\b(debug|bug|crash|error|fail(?:ing|ed|ure)?|stack ?trace|regression|broken|hang|deadlock|exception|debugging)\b/i],
  ['migration', /\b(migrat(?:e|ion|ing)|backfill|schema change|upgrade path|version bump)\b/i],
  ['refactoring', /\b(refactor|clean ?up|extract|restructure|rename|simplif|technical debt|deduplicate)\b/i],
  ['testing', /\b(test|spec|coverage|assertion|fixture|mock|regression suite|e2e)\b/i],
  ['performance', /\b(performance|optimi[sz]|latency|throughput|slow|speed ?up|profil(?:e|ing)|benchmark|memory leak|n\+1)\b/i],
  ['deployment', /\b(deploy|release|roll ?back|rollout|ci\/cd|pipeline|staging|production|container|docker|kubernetes|helm)\b/i],
  ['configuration', /\b(config|configuration|settings|env|environment variable|feature flag|secret|credential|yaml|json config)\b/i],
  ['documentation', /\b(document|documentation|readme|changelog|adr|explain|write ?up)\b/i],
  ['architecture', /\b(architect(?:ure)?|design|trade-?off|pattern|boundary|module structure|dependency)\b/i],
  ['investigation', /\b(investigat|research|explore|understand|why does|how does|root cause|trace)\b/i],
  ['implementation', /\b(implement|add|build|create|introduce|wire|integrate|support|feature|reuse|apply)\b/i],
];

const TECHNOLOGY_CUES: ReadonlyArray<readonly [string, RegExp]> = [
  ['postgres', /\bpostgres(?:ql)?\b/i],
  ['pgvector', /\bpgvector\b/i],
  ['sqlite', /\bsqlite\b/i],
  ['node', /\bnode(?:\.js)?\b/i],
  ['typescript', /\btypescript\b|\bts\b/i],
  ['react', /\breact\b/i],
  ['vite', /\bvite\b/i],
  ['express', /\bexpress\b/i],
  ['docker', /\bdocker\b/i],
  ['kubernetes', /\bkubernetes\b|\bk8s\b/i],
  ['helm', /\bhelm\b/i],
  ['python', /\bpython\b/i],
  ['rust', /\brust\b/i],
  ['opencode', /\bopencode\b/i],
  ['mongodb', /\bmongodb\b/i],
  ['redis', /\bredis\b/i],
];

const CONSTRAINT_CUES: ReadonlyArray<readonly [string, RegExp]> = [
  ['backward-compatibility', /\bbackward[- ]compat|backwards[- ]compat\b/i],
  ['performance-budget', /\bwithin \d+\s*ms\b|\blatency budget\b|\bperformance budget\b/i],
  ['no-breaking-change', /\bno[- ]breaking[- ]change|without breaking\b/i],
  ['must-preserve-data', /\bpreserve (?:the )?data|data loss\b/i],
  ['read-only', /\bread[- ]only\b/i],
  ['security', /\bsecurity|auth(?:entication|orization)?|vulnerab/i],
];

/**
 * Memory types worth surfacing per task type, strongest-first. This is a
 * DOCUMENTED, BOUNDED preference used only to annotate/annotate-order — it is
 * never applied as an undocumented score over the existing retrieval ranking.
 */
const TASK_KNOWLEDGE_TYPES: Record<AgentTaskType, Memory['type'][]> = {
  debugging: ['root_cause', 'problem', 'solution', 'lesson', 'technical_knowledge', 'decision'],
  implementation: ['solution', 'decision', 'requirement', 'technical_knowledge', 'constraint', 'lesson'],
  architecture: ['decision', 'constraint', 'requirement', 'technical_knowledge', 'solution', 'lesson'],
  refactoring: ['technical_knowledge', 'constraint', 'decision', 'lesson', 'requirement', 'solution'],
  configuration: ['technical_knowledge', 'constraint', 'requirement', 'decision', 'lesson', 'solution'],
  investigation: ['problem', 'root_cause', 'technical_knowledge', 'lesson', 'decision', 'unresolved_work'],
  documentation: ['decision', 'requirement', 'technical_knowledge', 'constraint', 'lesson', 'solution'],
  migration: ['constraint', 'decision', 'solution', 'technical_knowledge', 'requirement', 'problem'],
  testing: ['problem', 'root_cause', 'solution', 'lesson', 'requirement', 'technical_knowledge'],
  performance: ['problem', 'root_cause', 'solution', 'constraint', 'technical_knowledge', 'lesson'],
  deployment: ['constraint', 'decision', 'solution', 'problem', 'requirement', 'technical_knowledge'],
  unknown: ['technical_knowledge', 'decision', 'problem', 'solution', 'constraint', 'requirement', 'lesson', 'root_cause', 'unresolved_work'],
};

export interface RequestUnderstandingOptions {
  projectScope?: string | null;
  provider?: AgentRequestUnderstandingPort;
}

export class AgentRequestUnderstandingService {
  constructor(private readonly provider?: AgentRequestUnderstandingPort) {}

  get providerName(): string {
    return this.provider?.identity.provider ?? 'deterministic';
  }

  /**
   * Always succeeds. A provider failure degrades to the deterministic
   * classification — request understanding must never block retrieval.
   */
  async understand(
    request: string,
    options: RequestUnderstandingOptions = {},
  ): Promise<AgentRequestUnderstanding> {
    const projectScope = options.projectScope ?? null;
    const base = this.classifyDeterministically(request, projectScope);
    if (this.provider === undefined) return base;

    let proposal: AgentRequestProposal;
    try {
      const outcome = await this.provider.understandRequest(
        { request, projectScope },
        { promptVersion: AGENT_REQUEST_PROMPT_VERSION },
      );
      proposal = outcome.proposal;
    } catch {
      // Honest degradation: keep the deterministic result, mark uncertainty.
      return {
        ...base,
        uncertainty: [...base.uncertainty, 'request-understanding provider unavailable; deterministic classification used'],
      };
    }
    return this.mergeProvider(base, proposal, projectScope);
  }

  /** The whole heuristic is here, in one inspectable place. */
  classifyDeterministically(request: string, projectScope: string | null): AgentRequestUnderstanding {
    const text = request.trim();
    const taskType = TASK_CUES.find(([, pattern]) => pattern.test(text))?.[0] ?? 'unknown';
    const technologies = matchCues(text, TECHNOLOGY_CUES, AGENT_REQUEST_MAX_TECHNOLOGIES);
    const constraints = matchCues(text, CONSTRAINT_CUES, AGENT_REQUEST_MAX_CONSTRAINTS);
    const entities = extractEntities(text, AGENT_REQUEST_MAX_ENTITIES);

    const uncertainty: string[] = [];
    if (taskType === 'unknown') uncertainty.push('task type not recognised from the request text');
    if (text.length < 12) uncertainty.push('request is very short; intent is weakly grounded');
    if (technologies.length === 0) uncertainty.push('no technology could be identified');

    return {
      intent: text.length === 0 ? '' : truncate(text, 300),
      taskType,
      technologies,
      entities,
      constraints,
      likelyRelevantKnowledgeTypes: TASK_KNOWLEDGE_TYPES[taskType],
      projectScope,
      // Confidence reflects evidence, not a hidden model score.
      confidence: uncertainty.length === 0
        ? 0.7
        : uncertainty.length === 1
          ? 0.45
          : Math.min(0.95, 0.3 + 0.1 * (3 - uncertainty.length)),
      uncertainty,
      provider: 'deterministic',
    };
  }

  /**
   * Provider output is untrusted: unknown task types fall back to the
   * deterministic classification rather than being accepted, and a provider
   * can never exceed the deterministic ceiling or introduce instructions.
   */
  private mergeProvider(
    base: AgentRequestUnderstanding,
    proposal: AgentRequestProposal,
    projectScope: string | null,
  ): AgentRequestUnderstanding {
    const taskType = AGENT_TASK_TYPES.find((entry) => entry === proposal.taskType);
    const technologies = boundedStrings(proposal.technologies, AGENT_REQUEST_MAX_TECHNOLOGIES)
      .filter((value) => !isInstructionLike(value));
    const constraints = boundedStrings(proposal.constraints, AGENT_REQUEST_MAX_CONSTRAINTS)
      .filter((value) => !isInstructionLike(value));
    const intent = typeof proposal.intent === 'string' && proposal.intent.trim().length > 0 && !isInstructionLike(proposal.intent)
      ? truncate(proposal.intent.trim(), 300)
      : base.intent;

    const resolvedType = taskType ?? base.taskType;
    const uncertainty = [...base.uncertainty];
    if (taskType === undefined) uncertainty.push('provider returned no recognised task type; deterministic classification used');
    if (technologies.length === 0) uncertainty.push('provider returned no technology signals');

    return {
      intent,
      taskType: resolvedType,
      technologies: technologies.length > 0 ? technologies : base.technologies,
      entities: base.entities,
      constraints: constraints.length > 0 ? constraints : base.constraints,
      likelyRelevantKnowledgeTypes: TASK_KNOWLEDGE_TYPES[resolvedType],
      projectScope,
      confidence: Math.min(uncertainty.length === 0 ? 0.7 : 0.4, AI_CONFIDENCE_CEILING),
      uncertainty,
      provider: this.providerName,
    };
  }
}

function matchCues(text: string, cues: ReadonlyArray<readonly [string, RegExp]>, max: number): string[] {
  const found: string[] = [];
  for (const [label, pattern] of cues) {
    if (pattern.test(text)) found.push(label);
    if (found.length >= max) break;
  }
  return found;
}

/**
 * Entities are conservative: quoted strings and CamelCase/dotted identifiers.
 * This intentionally under-approximates rather than inventing named entities.
 */
function extractEntities(text: string, max: number): string[] {
  const found = new Set<string>();
  for (const match of text.matchAll(/"([^"]{2,60})"|'([^']{2,60})'/g)) {
    const value = (match[1] ?? match[2] ?? '').trim();
    if (value.length > 0 && !isInstructionLike(value)) found.add(value);
    if (found.size >= max) break;
  }
  if (found.size < max) {
    for (const match of text.matchAll(/\b([A-Z][a-z0-9]+(?:[A-Z][a-z0-9]+)+)\b/g)) {
      found.add(match[1]);
      if (found.size >= max) break;
    }
  }
  return [...found].slice(0, max);
}

function boundedStrings(value: unknown, max: number): string[] {
  if (!Array.isArray(value)) return [];
  return value
    .filter((entry): entry is string => typeof entry === 'string' && entry.trim().length > 0)
    .map((entry) => truncate(entry.trim(), 80))
    .slice(0, max);
}

function truncate(value: string, max: number): string {
  return value.length <= max ? value : `${value.slice(0, max)}…`;
}

export { TASK_CUES, TASK_KNOWLEDGE_TYPES };
