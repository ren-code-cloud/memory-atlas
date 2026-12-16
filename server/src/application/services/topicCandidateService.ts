/**
 * Validates untrusted topic proposals against curated session evidence.
 * Provenance fields are derived from stored records; candidates never write Memory.
 */
import type { RawRecord, Session } from '../../../../src/domain';
import {
  AI_CONFIDENCE_CEILING,
} from '../../../../src/domain';
import type {
  CuratedSession,
  SessionUnderstandingPort,
  TopicCandidate,
  TopicCandidateRejection,
  TopicKnowledge,
  TopicKnowledgeArtifact,
  TopicProposal,
} from '../ports';
import { ValidationError } from '../errors';
import {
  CURATED_TRANSCRIPT_CHAR_BUDGET,
  buildCuratedSession,
} from './sessionCurationService';
import {
  buildTopicKnowledgeArtifact,
  SESSION_UNDERSTANDING_MAX_TOPICS,
  TOPIC_SUMMARY_MAX_CHARS,
  TOPIC_TITLE_MAX_CHARS,
  TOPIC_WHY_MAX_CHARS,
} from './topicKnowledgeArtifact';
import {
  TopicKnowledgeValidationError,
  validateTopicKnowledge,
} from './topicKnowledgeValidation';

export const SESSION_UNDERSTANDING_PROMPT_VERSION = 'phase11-topic-knowledge-v2';

export interface SessionUnderstandingOutcome {
  sessionId: string;
  /** Empty when the session has no semantic records — honest, never fabricated. */
  candidates: TopicCandidate[];
  /** Present when curation found nothing semantic; the port is NOT consulted. */
  emptyReason?: 'no-semantic-records';
  curatedRecordCount: number;
  excludedRecordCount: number;
  meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
}

export class TopicCandidateService {
  constructor(
    private readonly understanding: SessionUnderstandingPort,
    private readonly generateId: () => string,
  ) {}

  /**
   * Proposes topic candidates for one captured session.
   * Callers supply the fetched aggregate; this service performs no writes.
   */
  async proposeTopics(session: Session, records: RawRecord[]): Promise<SessionUnderstandingOutcome> {
    const startedAt = Date.now();

    const curated = buildCuratedSession(session, records);

    if (curated.records.length === 0) {
      return {
        sessionId: session.id,
        candidates: [],
        emptyReason: 'no-semantic-records',
        curatedRecordCount: 0,
        excludedRecordCount: curated.excluded.length,
        meta: this.meta(startedAt),
      };
    }

    if (curated.totalContentChars > CURATED_TRANSCRIPT_CHAR_BUDGET) {
      // Fail before the provider call rather than silently dropping content.
      throw new ValidationError(
        `Curated transcript of ${curated.totalContentChars} characters exceeds the ` +
        `${CURATED_TRANSCRIPT_CHAR_BUDGET}-character single-request budget; ` +
        `session ${session.id} requires long-session orchestration (Phase 13D)`,
      );
    }

    const outcome = await this.understanding.understandSession(curated, {
      promptVersion: SESSION_UNDERSTANDING_PROMPT_VERSION,
    });
    if (outcome.topics.length > SESSION_UNDERSTANDING_MAX_TOPICS) {
      throw new ValidationError(
        `Provider returned ${outcome.topics.length} topics; the limit is ${SESSION_UNDERSTANDING_MAX_TOPICS}`,
      );
    }

    // Evidence lookup over SEMANTIC records only — citing an excluded
    // metadata record is a provenance rejection, not silent acceptance.
    const evidence = new Map(curated.records.map((record) => [record.id, record]));

    const runCreatedAt = new Date().toISOString();
    const candidates = outcome.topics.map((proposal) =>
      this.buildCandidate(proposal, {
        session,
        evidence,
        provider: outcome.meta.provider,
        model: outcome.meta.model,
        promptVersion: SESSION_UNDERSTANDING_PROMPT_VERSION,
        createdAt: runCreatedAt,
      }),
    );

    return {
      sessionId: session.id,
      candidates,
      curatedRecordCount: curated.records.length,
      excludedRecordCount: curated.excluded.length,
      meta: {
        ...this.meta(startedAt),
        provider: outcome.meta.provider,
        ...(outcome.meta.model !== undefined ? { model: outcome.meta.model } : {}),
      },
    };
  }

  private buildCandidate(
    proposal: TopicProposal,
    ctx: {
      session: Session;
      evidence: Map<string, CuratedSession['records'][number]>;
      provider: string;
      model?: string;
      promptVersion: string;
      createdAt: string;
    },
  ): TopicCandidate {
    const rejections: TopicCandidateRejection[] = [];

    // --- Stage 1: schema -----------------------------------------------------
    const title = requireText(proposal.title, TOPIC_TITLE_MAX_CHARS);
    if (!title.ok) rejections.push({ stage: 'schema', rule: 'title-required', detail: title.detail });
    const summary = requireText(proposal.summary, TOPIC_SUMMARY_MAX_CHARS);
    if (!summary.ok) rejections.push({ stage: 'schema', rule: 'summary-required', detail: summary.detail });

    for (const field of ['whyDiscussed', 'whyNeeded', 'whyImportant'] as const) {
      const raw = proposal[field];
      if (raw !== undefined && (typeof raw !== 'string' || raw.length > TOPIC_WHY_MAX_CHARS)) {
        rejections.push({
          stage: 'schema',
          rule: 'why-shape',
          detail: `"${field}" must be a bounded string when present`,
        });
      }
    }
    if (proposal.confidence !== undefined) {
      const value = Number(proposal.confidence);
      if (!Number.isFinite(value) || value < 0 || value > 1) {
        rejections.push({
          stage: 'schema',
          rule: 'confidence-range',
          detail: `confidence ${String(proposal.confidence)} outside 0..1`,
        });
      }
    }
    if (!Array.isArray(proposal.supportingRecordIds) || proposal.supportingRecordIds.length === 0) {
      rejections.push({
        stage: 'schema',
        rule: 'supporting-records-required',
        detail: '"supportingRecordIds" must be a non-empty array',
      });
    }

    // --- Stage 2: provenance (only meaningful when shape held) ---------------
    const supporting: string[] = [];
    if (Array.isArray(proposal.supportingRecordIds)) {
      const seen = new Set<string>();
      for (const raw of proposal.supportingRecordIds) {
        if (typeof raw !== 'string') {
          rejections.push({
            stage: 'provenance',
            rule: 'malformed-identifier',
            detail: `supportingRecordIds entries must be strings (got ${typeof raw})`,
          });
          continue;
        }
        if (seen.has(raw)) continue; // duplicate citation: collapsed deterministically
        seen.add(raw);
        const record = ctx.evidence.get(raw);
        if (!record) {
          rejections.push({
            stage: 'provenance',
            rule: 'unknown-record',
            detail:
              `recordId "${raw}" is not part of session ${ctx.session.id}'s semantic ` +
              `evidence (fabricated, cross-session, or excluded metadata)`,
          });
          continue;
        }
        supporting.push(raw);
      }
      if (supporting.length === 0 && seen.size > 0) {
        rejections.push({
          stage: 'provenance',
          rule: 'evidence-required',
          detail: 'no proposed record id resolved to semantic evidence',
        });
      }
    }

    const supportedRecords = supporting
      .map((id) => ctx.evidence.get(id)!)
      .sort((a, b) => a.sequence - b.sequence);
    const orderedSupporting = supportedRecords.map((record) => record.id);
    const firstAt = supportedRecords[0]?.occurredAt ?? '';
    const lastAt = supportedRecords[supportedRecords.length - 1]?.occurredAt ?? '';
    let knowledge: TopicKnowledge | undefined;
    if (orderedSupporting.length > 0) {
      try {
        knowledge = validateTopicKnowledge(proposal.knowledge, new Set(orderedSupporting));
      } catch (error) {
        if (error instanceof TopicKnowledgeValidationError) {
          rejections.push({
            stage: error.rule === 'knowledge-evidence-unknown-record' ? 'provenance' : 'schema',
            rule: error.rule,
            detail: error.detail,
          });
        } else {
          throw error;
        }
      }
    }
    let artifact: TopicKnowledgeArtifact | undefined;
    if (knowledge !== undefined && title.ok && summary.ok) {
      try {
        artifact = buildTopicKnowledgeArtifact({
          session: ctx.session,
          title: title.value,
          summary: summary.value,
          knowledge,
          sourceRecords: supportedRecords,
          provider: ctx.provider,
          ...(ctx.model !== undefined ? { model: ctx.model } : {}),
          promptVersion: ctx.promptVersion,
          createdAt: ctx.createdAt,
        });
      } catch (error) {
        rejections.push({
          stage: 'budget',
          rule: 'knowledge-document-bounded',
          detail: error instanceof Error ? error.message : String(error),
        });
      }
    }
    const document = artifact?.markdown;

    const confidence = proposal.confidence === undefined
      ? undefined
      : Math.min(Number(proposal.confidence), AI_CONFIDENCE_CEILING);

    return {
      id: this.generateId(),
      sessionId: ctx.session.id, // Rule 2: system-derived association
      title: title.ok ? title.value : String(proposal.title ?? ''),
      summary: summary.ok ? summary.value : String(proposal.summary ?? ''),
      ...(typeof proposal.whyDiscussed === 'string' ? { whyDiscussed: proposal.whyDiscussed } : {}),
      ...(typeof proposal.whyNeeded === 'string' ? { whyNeeded: proposal.whyNeeded } : {}),
      ...(typeof proposal.whyImportant === 'string' ? { whyImportant: proposal.whyImportant } : {}),
      ...(document !== undefined ? { document } : {}),
      ...(artifact !== undefined ? { artifact } : {}),
      ...(confidence !== undefined && Number.isFinite(confidence) ? { confidence } : {}),
      supportingRecordIds: orderedSupporting,
      sourceSequenceRange: {
        first: supportedRecords[0]?.sequence ?? -1,
        last: supportedRecords[supportedRecords.length - 1]?.sequence ?? -1,
      },
      firstSupportingRecordAt: firstAt,
      lastSupportingRecordAt: lastAt,
      status: rejections.length === 0 ? 'valid' : 'rejected',
      rejections,
    };
  }

  private meta(startedAt: number) {
    return {
      provider: this.understanding.identity.provider,
      promptVersion: SESSION_UNDERSTANDING_PROMPT_VERSION,
      durationMs: Date.now() - startedAt,
    };
  }
}

function requireText(value: unknown, maxChars: number): { ok: true; value: string } | { ok: false; detail: string } {
  if (typeof value !== 'string' || value.trim().length === 0 || value.length > maxChars) {
    return {
      ok: false,
      detail: `expected non-empty string of at most ${maxChars} characters (got ${value === undefined ? 'missing' : typeof value})`,
    };
  }
  return { ok: true, value: value.trim() };
}
