/** Curates captured human/agent records for understanding without writes. */
import type {
  CuratedSession,
  CuratedSessionRecord,
} from '../ports';
import type { RawRecord, Session } from '../../../../src/domain';

/** Upper bound for one direct understanding request; oversized transcripts fail before the provider call. */
export const CURATED_TRANSCRIPT_CHAR_BUDGET = 200_000;

export function isSemanticRecord(record: RawRecord): record is RawRecord & { author: 'human' | 'agent' } {
  return record.author === 'human' || record.author === 'agent';
}

/**
 * Curates one session's ordered records. Never throws for data reasons:
 * a metadata-only or empty session yields an honest empty `records` array.
 */
export function buildCuratedSession(session: Session, records: RawRecord[]): CuratedSession {
  const ordered = [...records].sort((a, b) => a.sequence - b.sequence);

  const semantic: CuratedSessionRecord[] = [];
  const excluded: CuratedSession['excluded'] = [];
  let totalContentChars = 0;

  for (const record of ordered) {
    if (isSemanticRecord(record)) {
      semantic.push({
        id: record.id,
        sequence: record.sequence,
        author: record.author,
        content: record.content,
        occurredAt: record.occurredAt,
      });
      totalContentChars += record.content.length;
    } else {
      // author === 'system' | 'tool' — capture metadata / non-conversational
      // output (delivered-context notes, failure notes, tool output).
      // Recorded as an explicit exclusion so audits see every drop.
      excluded.push({ recordId: record.id, reason: 'non-semantic' });
    }
  }

  return {
    sessionId: session.id,
    title: session.title,
    startedAt: session.startedAt,
    projectId: session.projectId,
    records: semantic,
    excluded,
    totalContentChars,
  };
}
