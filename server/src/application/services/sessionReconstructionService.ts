/** Reconstructs a deterministic presentation of immutable captured records. */
import type { RawRecord, Session } from '../../../../src/domain';

/** Deterministic classification of one captured record for presentation. */
export interface ReconstructedEntry {
  recordId: string;
  sequence: number;
  occurredAt: string;
  /** How this record presents in the readable conversation layer. */
  layer: 'conversation' | 'technical' | 'system-note';
  /** Presentation author: User | Agent | Tool | Atlas — verbatim source role. */
  speaker: 'User' | 'Agent' | 'Tool' | 'Atlas';
  /** Verbatim record content (never rewritten). */
  content: string;
}

export interface ReconstructedConversation {
  sessionId: string;
  sessionTitle: string;
  startedAt: string;
  endedAt?: string;
  /** Ordered presentation entries (capture order = chronology authority). */
  entries: ReconstructedEntry[];
  /** Honest layer counts (conversation vs technical vs system notes). */
  counts: { conversation: number; technical: number; systemNotes: number };
  /** True when the session carries no reconstructible dialogue at all. */
  conversationAvailable: boolean;
}


const SPEAKER_BY_AUTHOR: Record<RawRecord['author'], ReconstructedEntry['speaker']> = {
  human: 'User',
  agent: 'Agent',
  tool: 'Tool',
  system: 'Atlas',
};

/**
 * Reconstructs the readable conversation. Technical records remain honest
 * technical evidence — tool output is NEVER transformed into user/agent
 * dialogue. Deterministic: identical inputs yield identical output.
 */
export function reconstructSession(session: Session, records: RawRecord[]): ReconstructedConversation {
  const ordered = [...records].sort((a, b) => a.sequence - b.sequence);
  const entries: ReconstructedEntry[] = ordered.map((record) => {
    const layer: ReconstructedEntry['layer'] = record.author === 'system'
      ? 'system-note'
      : record.kind === 'message'
        ? 'conversation'
        : 'technical';
    return {
      recordId: record.id,
      sequence: record.sequence,
      occurredAt: record.occurredAt,
      layer,
      speaker: SPEAKER_BY_AUTHOR[record.author],
      content: record.content,
    };
  });
  const counts = {
    conversation: entries.filter((entry) => entry.layer === 'conversation').length,
    technical: entries.filter((entry) => entry.layer === 'technical').length,
    systemNotes: entries.filter((entry) => entry.layer === 'system-note').length,
  };
  return {
    sessionId: session.id,
    sessionTitle: session.title,
    startedAt: session.startedAt,
    endedAt: session.endedAt,
    entries,
    counts,
    conversationAvailable: counts.conversation > 0,
  };
}

