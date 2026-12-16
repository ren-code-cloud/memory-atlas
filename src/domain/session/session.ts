import type { IsoTimestamp, ProjectId, RawRecordId, SessionId } from '../shared/identifiers';

/** Session activity categories, separate from durable Memory types. */
export const SESSION_KINDS = [
  'chat',
  'coding_agent',
  'research',
  'planning',
  'manual_note',
] as const;
export type SessionKind = (typeof SESSION_KINDS)[number];

export const UNDERSTANDING_STATUSES = ['pending', 'understood', 'failed'] as const;
export type UnderstandingStatus = (typeof UNDERSTANDING_STATUSES)[number];

/** A bounded capture unit; one session may produce zero or many Memories. */
export interface Session {
  id: SessionId;
  /** Primary project context. Null for agent/user-level work with no project. */
  projectId: ProjectId | null;
  title: string;
  kind: SessionKind;
  startedAt: IsoTimestamp;
  endedAt?: IsoTimestamp;
  /** Pipeline progress of "session understanding" (raw archive -> structured memories). */
  understandingStatus: UnderstandingStatus;
  /** Condensed understanding of what happened, written during extraction. */
  summary?: string;
  /**
   * Free-form label of the tool/agent that produced this session
   * (e.g. "opencode", "claude"). Plain data on purpose — the domain is not
   * coupled to any specific agent or provider.
   */
  originTool?: string;
}

/** Who produced a raw record. */
export const RECORD_AUTHORS = ['human', 'agent', 'tool', 'system'] as const;
export type RecordAuthor = (typeof RECORD_AUTHORS)[number];

/** Atomic, immutable evidence recorded during a session. */
export const RAW_RECORD_KINDS = [
  'message',
  'tool_output',
  'work_event',
  'file_change',
  'note',
] as const;
export type RawRecordKind = (typeof RAW_RECORD_KINDS)[number];

export interface RawRecord {
  id: RawRecordId;
  sessionId: SessionId;
  /** Strictly increasing position within the session; preserves conversation order. */
  sequence: number;
  kind: RawRecordKind;
  author: RecordAuthor;
  /** Verbatim content (or a stable reference string for file changes). */
  content: string;
  occurredAt: IsoTimestamp;
}

function isIsoTimestamp(value: string): boolean {
  return !Number.isNaN(Date.parse(value));
}

export interface EntityViolation {
  entity: 'session' | 'raw_record';
  entityId: string;
  rule: string;
  detail: string;
}

export function validateSession(session: Session): EntityViolation[] {
  const violations: EntityViolation[] = [];
  const add = (rule: string, detail: string) =>
    violations.push({ entity: 'session', entityId: session.id, rule, detail });

  if (!SESSION_KINDS.includes(session.kind)) add('kind-controlled', `Unknown kind "${session.kind}"`);
  if (!UNDERSTANDING_STATUSES.includes(session.understandingStatus)) {
    add('understanding-controlled', `Unknown status "${session.understandingStatus}"`);
  }
  if (session.title.trim().length === 0) add('title-present', 'Title must not be empty');
  if (!isIsoTimestamp(session.startedAt)) add('started-at-valid', 'startedAt must be an ISO timestamp');
  if (session.endedAt !== undefined) {
    if (!isIsoTimestamp(session.endedAt)) {
      add('ended-at-valid', 'endedAt must be an ISO timestamp');
    } else if (Date.parse(session.endedAt) < Date.parse(session.startedAt)) {
      add('time-ordering', 'endedAt must not precede startedAt');
    }
  }
  return violations;
}

export function validateRawRecord(record: RawRecord): EntityViolation[] {
  const violations: EntityViolation[] = [];
  const add = (rule: string, detail: string) =>
    violations.push({ entity: 'raw_record', entityId: record.id, rule, detail });

  if (!RAW_RECORD_KINDS.includes(record.kind)) add('kind-controlled', `Unknown kind "${record.kind}"`);
  if (!RECORD_AUTHORS.includes(record.author)) add('author-controlled', `Unknown author "${record.author}"`);
  if (!Number.isInteger(record.sequence) || record.sequence < 0) {
    add('sequence-valid', 'sequence must be a non-negative integer');
  }
  if (record.content.trim().length === 0) add('content-present', 'Content must not be empty');
  if (!isIsoTimestamp(record.occurredAt)) add('occurred-at-valid', 'occurredAt must be an ISO timestamp');
  return violations;
}

/**
 * Ingestion-level ordering rule: sequences must be unique and strictly
 * increasing in submission order so conversation order survives storage.
 */
export function validateRecordOrder(records: RawRecord[]): EntityViolation[] {
  if (records.length < 2) return [];
  const violations: EntityViolation[] = [];
  for (let i = 1; i < records.length; i += 1) {
    const previous = records[i - 1];
    const current = records[i];
    if (current.sequence <= previous.sequence) {
      violations.push({
        entity: 'raw_record',
        entityId: current.id,
        rule: 'order-strictly-increasing',
        detail: `sequence ${current.sequence} does not follow ${previous.sequence}`,
      });
    }
  }
  return violations;
}
