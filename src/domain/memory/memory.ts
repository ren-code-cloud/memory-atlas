import type {
  FeatureId,
  IsoTimestamp,
  MemoryId,
  MemorySourceId,
  ProjectId,
  RawRecordId,
  SessionId,
} from '../shared/identifiers';

/** Controlled taxonomy of durable knowledge categories. */
export const MEMORY_TYPES = [
  'decision',
  'requirement',
  'constraint',
  'problem',
  'root_cause',
  'solution',
  'lesson',
  'technical_knowledge',
  'unresolved_work',
] as const;
export type MemoryType = (typeof MEMORY_TYPES)[number];

export const MEMORY_TYPE_META: Record<
  MemoryType,
  { label: string; meaning: string }
> = {
  decision: {
    label: 'Decision',
    meaning:
      'A choice made among alternatives, with rationale. The record of what was decided and why.',
  },
  requirement: {
    label: 'Requirement',
    meaning: 'What the system or product must do or satisfy — desired behavior or outcome.',
  },
  constraint: {
    label: 'Constraint',
    meaning:
      'A limiting condition that restricts options — technical, business, legal, or resource boundaries the work must operate within.',
  },
  problem: {
    label: 'Problem',
    meaning: 'An observed malfunction, failure, or gap, described by its symptoms and impact.',
  },
  root_cause: {
    label: 'Root Cause',
    meaning:
      'The identified underlying cause that explains why a problem occurred. Not a symptom; not the fix.',
  },
  solution: {
    label: 'Solution',
    meaning: 'An applied or proposed resolution to a problem or root cause.',
  },
  lesson: {
    label: 'Lesson',
    meaning:
      'An insight about what worked, what did not, and what to do differently — guidance for future work.',
  },
  technical_knowledge: {
    label: 'Technical Knowledge',
    meaning:
      'Factual knowledge about systems, tools, patterns, configurations, or implementations as they are (or were). Includes architecture facts and implementation details.',
  },
  unresolved_work: {
    label: 'Unresolved Work',
    meaning:
      'An open thread: deferred item, known limitation, pending follow-up, or abandoned-but-documented direction.',
  },
};

/** Lifecycle states for durable Memory. */
export const MEMORY_STATUSES = ['active', 'superseded', 'invalidated', 'archived'] as const;
export type MemoryStatus = (typeof MEMORY_STATUSES)[number];

/** How valuable this knowledge is expected to be for future retrieval. */
export const IMPORTANCE_LEVELS = ['critical', 'high', 'medium', 'low'] as const;
export type ImportanceLevel = (typeof IMPORTANCE_LEVELS)[number];

/** Retrieval confidence on a 0..1 scale. */
export type Confidence = number;

export const CONFIDENCE_BANDS = { high: 0.85, medium: 0.5 } as const;

export type ConfidenceBand = 'high' | 'medium' | 'low';

export function confidenceBand(confidence: Confidence): ConfidenceBand {
  if (confidence >= CONFIDENCE_BANDS.high) return 'high';
  if (confidence >= CONFIDENCE_BANDS.medium) return 'medium';
  return 'low';
}

/** Default confidence for knowledge authored directly by the human owner. */
export const HUMAN_AUTHORED_CONFIDENCE = 0.9;

/** Whether a memory belongs to one project or is agent/user-level knowledge. */
export const MEMORY_SCOPES = ['project', 'global'] as const;
export type MemoryScope = (typeof MEMORY_SCOPES)[number];

/**
 * Authorship provenance; it does not grant lifecycle authority.
 * AI-extracted Memory follows the same lifecycle rules as human-authored Memory.
 */
export const MEMORY_ORIGINS = ['human', 'ai_extraction'] as const;
export type MemoryOrigin = (typeof MEMORY_ORIGINS)[number];

/** Corpus classification is independent of authorship, lifecycle, and reuse outcome. */
export const MEMORY_CORPUS_TYPES = ['canonical', 'fixture'] as const;
export type MemoryCorpus = (typeof MEMORY_CORPUS_TYPES)[number];

/** AI confidence must not exceed the human-authored default. */
export const AI_CONFIDENCE_CEILING = 0.95;

export interface Memory {
  id: MemoryId;

  // Identity & classification
  type: MemoryType;
  scope: MemoryScope;
  /** Primary project context. Required when scope === 'project'; null only for global memories. */
  projectId: ProjectId | null;
  /** Optional finer-grained feature contexts within the primary project. */
  featureIds: FeatureId[];

  // Content
  title: string;
  /** Full self-contained statement of the knowledge. */
  content: string;
  /** Retrieval-friendly condensation used by search and list views. */
  summary: string;
  /** Normalized classification tags. */
  tags: string[];

  // Intelligence
  importance: ImportanceLevel;
  confidence: Confidence;

  // Lifecycle
  status: MemoryStatus;

  // Authorship provenance
  origin: MemoryOrigin;

  /** Optional corpus classification; absent means canonical. */
  corpus?: MemoryCorpus;

  // Provenance
  sources: MemorySource[];

  // Temporal
  createdAt: IsoTimestamp;
  updatedAt: IsoTimestamp;
  /**
   * When the knowledge became true in the world (a decision may be recorded
   * days after it took effect; a problem may describe an earlier incident).
   * Defaults to createdAt when absent.
   */
  knowledgeEffectiveAt?: IsoTimestamp;
}

/** Provenance link from Memory to supporting evidence. */
export const SOURCE_KINDS = ['raw_record', 'human_entry', 'external'] as const;
export type SourceKind = (typeof SOURCE_KINDS)[number];

export const SOURCE_ROLES = ['primary', 'supporting'] as const;
export type SourceRole = (typeof SOURCE_ROLES)[number];

export interface MemorySource {
  id: MemorySourceId;
  kind: SourceKind;
  role: SourceRole;

  /** Required when kind === 'raw_record'. Deep trace: session -> record. */
  sessionId?: SessionId;
  recordId?: RawRecordId;

  /** Required when kind === 'external': URL, file path, or stable locator. */
  externalRef?: string;

  /** Short verbatim quote from the evidence, bounded for display. Optional. */
  excerpt?: string;
  note?: string;
}

export interface Violation {
  memoryId: MemoryId;
  rule: string;
  detail: string;
}

const EXCERPT_MAX_LENGTH = 280;

export function validateMemory(memory: Memory): Violation[] {
  const violations: Violation[] = [];
  const add = (rule: string, detail: string) => violations.push({ memoryId: memory.id, rule, detail });

  if (!MEMORY_TYPES.includes(memory.type)) add('type-controlled', `Unknown type "${memory.type}"`);
  if (!MEMORY_STATUSES.includes(memory.status)) add('status-controlled', `Unknown status "${memory.status}"`);
  if (!IMPORTANCE_LEVELS.includes(memory.importance)) add('importance-controlled', `Unknown importance "${memory.importance}"`);
  if (!MEMORY_ORIGINS.includes(memory.origin)) add('origin-controlled', `Unknown origin "${memory.origin}"`);
  if (memory.corpus !== undefined && !MEMORY_CORPUS_TYPES.includes(memory.corpus)) {
    add('corpus-controlled', `Unknown corpus "${String(memory.corpus)}"`);
  }

  if (memory.scope === 'global' && memory.projectId !== null) {
    add('scope-project-consistency', 'Global memories must not carry a projectId');
  }
  if (memory.scope === 'project' && memory.projectId === null) {
    add('scope-project-consistency', 'Project-scoped memories require a primary project');
  }

  if (memory.title.trim().length === 0) add('content-present', 'Title must not be empty');
  if (memory.content.trim().length === 0) add('content-present', 'Content must not be empty');

  if (memory.confidence < 0 || memory.confidence > 1 || Number.isNaN(memory.confidence)) {
    add('confidence-range', `Confidence ${memory.confidence} outside 0..1`);
  }

  if (memory.sources.length === 0) {
    add('provenance-required', 'Every memory requires at least one source');
  }
  for (const source of memory.sources) {
    if (source.kind === 'raw_record' && !(source.sessionId && source.recordId)) {
      add('provenance-required', 'raw_record sources require sessionId and recordId');
    }
    if (source.kind === 'external' && !source.externalRef) {
      add('provenance-required', 'external sources require externalRef');
    }
    if (source.excerpt && source.excerpt.length > EXCERPT_MAX_LENGTH) {
      add('excerpt-bounded', 'Excerpt exceeds display bound');
    }
  }

  return violations;
}

/** Canonical tag normalization for the domain. */
export function normalizeTag(raw: string): string {
  return raw.trim().toLowerCase().replace(/\s+/g, ' ');
}
