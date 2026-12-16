/** Converts untrusted provider proposals into validated, non-persistent candidates. */
import {
  AI_CONFIDENCE_CEILING,
  IMPORTANCE_LEVELS,
  MEMORY_TYPES,
  normalizeTag,
  validateMemory,
  type Memory,
} from '../../../../src/domain';
import type {
  ExtractionResult,
  LLMExtractionPort,
  MemoryAtlasStore,
  RawExtractionProposal,
} from '../ports';
import { ConflictError, LLMProviderError, NotFoundError, ValidationError } from '../errors';

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export const EXTRACTION_INSTRUCTION_VERSION = 'phase5-extract-v1';

export interface CandidateRejection {
  stage: 'schema' | 'domain' | 'provenance';
  rule: string;
  detail: string;
}

export interface MemoryCandidate {
  /** Fully-formed proposed memory. Meaningful only when status === 'valid'. */
  proposal: Memory | null;
  status: 'valid' | 'rejected';
  rejections: CandidateRejection[];
}

export interface ExtractionOutcome {
  sessionId: string;
  meta: ExtractionResult['meta'];
  candidates: MemoryCandidate[];
}

export class AiExtractionService {
  constructor(
    private readonly store: MemoryAtlasStore,
    private readonly llm: LLMExtractionPort,
    private readonly generateId: () => string,
    private readonly now: () => Date = () => new Date(),
  ) {}

  async extractFromSession(sessionId: string): Promise<ExtractionOutcome> {
    if (!UUID_PATTERN.test(sessionId)) throw new ValidationError(`Malformed session id: ${sessionId}`);
    const session = await this.store.sessions.getById(sessionId);
    if (!session) throw new NotFoundError('Session', sessionId);

    // Extraction operates only on fully comprehended sessions. Re-extraction
    // remains human-gated because persistence requires a separate approval step.
    if (session.understandingStatus !== 'understood') {
      throw new ConflictError(
        `Session understanding is '${session.understandingStatus}'; extraction requires 'understood'`,
      );
    }

    const records = await this.store.rawRecords.listBySession(sessionId);
    let result: ExtractionResult;
    try {
      result = await this.llm.extractMemories({
        session,
        records,
        instructionVersion: EXTRACTION_INSTRUCTION_VERSION,
      });
    } catch (error) {
      // Provider failures must never surface as partial results or writes.
      if (error instanceof LLMProviderError) throw error;
      throw new LLMProviderError('unavailable', (error as Error).message);
    }

    // Evidence lookup once; every candidate's provenance is checked against it.
    const evidenceIds = new Set(records.map((record) => record.id));

    const candidates = result.proposals.map((proposal) =>
      this.buildCandidate(proposal, {
        sessionId,
        projectId: session.projectId,
        evidenceIds,
        meta: result.meta,
      }),
    );

    return {
      sessionId,
      meta: result.meta,
      candidates,
    };
  }

  // -------------------------------------------------------------------------
  // Candidate construction — untrusted payload -> validated proposal.
  // -------------------------------------------------------------------------

  private buildCandidate(
    proposal: RawExtractionProposal,
    ctx: {
      sessionId: string;
      projectId: string | null;
      evidenceIds: Set<string>;
      meta: ExtractionResult['meta'];
    },
  ): MemoryCandidate {
    const rejections: CandidateRejection[] = [];

    // Validate the untrusted payload before building a domain object.
    const schema = this.validateSchema(proposal);
    rejections.push(...schema.map((r) => ({ ...r, stage: 'schema' as const })));

    const memory = schema.length === 0
      ? this.buildMemory(proposal, {
          sessionId: ctx.sessionId,
          projectId: ctx.projectId,
          meta: ctx.meta,
        })
      : null;

    // Domain validation is applied after construction.
    if (memory) {
      for (const violation of validateMemory(memory)) {
        rejections.push({ stage: 'domain', rule: violation.rule, detail: violation.detail });
      }
    }

    // Provenance is checked against the captured session evidence.
    if (memory) {
      const sourceRecordIds = memory.sources
        .filter((s) => s.kind === 'raw_record')
        .map((s) => s.recordId as string);
      if (sourceRecordIds.length === 0) {
        rejections.push({
          stage: 'provenance',
          rule: 'evidence-required',
          detail: 'AI candidates must cite at least one raw record from the extracted session',
        });
      }
      for (const recordId of sourceRecordIds) {
        if (!UUID_PATTERN.test(recordId)) {
          rejections.push({ stage: 'provenance', rule: 'malformed-identifier', detail: `recordId "${recordId}"` });
        } else if (!ctx.evidenceIds.has(recordId)) {
          rejections.push({
            stage: 'provenance',
            rule: 'hallucinated-evidence',
            detail: `recordId does not exist in session ${ctx.sessionId}`,
          });
        }
      }
    }

    return {
      proposal: rejections.length === 0 ? memory : null,
      status: rejections.length === 0 ? 'valid' : 'rejected',
      rejections,
    };
  }

  /** Structural checks on the raw payload. Returns schema violations. */
  private validateSchema(p: RawExtractionProposal): Array<{ rule: string; detail: string }> {
    const violations: Array<{ rule: string; detail: string }> = [];
    const add = (rule: string, detail: string) => violations.push({ rule, detail });

    if (typeof p !== 'object' || p === null || Array.isArray(p)) {
      add('payload-object', 'proposal must be a JSON object');
      return violations;
    }
    for (const field of ['type', 'title', 'content', 'summary', 'confidence'] as const) {
      const value = p[field];
      if (typeof value !== 'string' && typeof value !== 'number') {
        add('field-required', `missing or invalid "${field}"`);
      }
    }
    if (typeof p.type === 'string' && !(MEMORY_TYPES as readonly string[]).includes(p.type)) {
      add('type-controlled', `unknown type "${p.type}"`);
    }
    if (
      typeof p.importance !== 'undefined' &&
      typeof p.importance === 'string' &&
      !(IMPORTANCE_LEVELS as readonly string[]).includes(p.importance)
    ) {
      add('importance-controlled', `unknown importance "${p.importance}"`);
    }
    if (!Array.isArray(p.sourceRecordIds)) {
      add('provenance-shape', '"sourceRecordIds" must be an array of record ids');
    } else if (p.sourceRecordIds.length === 0) {
      add('provenance-required', 'at least one source record id is required');
    }
    if (p.tags !== undefined && !Array.isArray(p.tags)) {
      add('tags-shape', '"tags" must be an array when present');
    }
    return violations;
  }

  /**
   * Builds the proposed Memory. Security-relevant fields are DERIVED FROM THE
   * SESSION, not taken from the model: scope, projectId, origin, lifecycle
   * state, identity, timestamps. The model proposes knowledge content only.
   */
  private buildMemory(
    p: RawExtractionProposal,
    ctx: {
      sessionId: string;
      projectId: string | null;
      meta: ExtractionResult['meta'];
    },
  ): Memory {
    const nowIso = this.now().toISOString();
    const confidenceRaw = Number(p.confidence);
    const confidence = Number.isFinite(confidenceRaw)
      ? Math.min(Math.max(confidenceRaw, 0), AI_CONFIDENCE_CEILING)
      : AI_CONFIDENCE_CEILING;

    const tags = Array.isArray(p.tags)
      ? [...new Set(p.tags.filter((t): t is string => typeof t === 'string').map(normalizeTag))].sort()
      : [];

    const sources = (Array.isArray(p.sourceRecordIds) ? p.sourceRecordIds : [])
      .filter((id): id is string => typeof id === 'string')
      .map((recordId) => ({
        id: this.generateId(),
        kind: 'raw_record' as const,
        role: 'primary' as const,
        sessionId: ctx.sessionId,
        recordId,
      }));

    return {
      id: this.generateId(),
      type: p.type as Memory['type'],
      scope: ctx.projectId === null ? 'global' : 'project',
      projectId: ctx.projectId,
      featureIds: [],
      title: String(p.title),
      content: String(p.content),
      summary: String(p.summary),
      importance: (typeof p.importance === 'string' ? p.importance : 'medium') as Memory['importance'],
      confidence,
      status: 'active',
      origin: 'ai_extraction',
      sources,
      tags,
      createdAt: nowIso,
      updatedAt: nowIso,
    };
  }
}
