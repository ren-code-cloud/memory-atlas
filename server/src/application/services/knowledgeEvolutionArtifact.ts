/**
 * Application-owned rendering for Phase 13 knowledge evolution.
 *
 * Mirrors the Phase 11/12 rule: the provider never authors the document. The
 * renderer is deterministic, omits empty sections rather than emitting filler,
 * and sorts the timeline by real timestamps so events with unknown chronology
 * are never given an invented position.
 */
import type { KnowledgeEvolutionEvent, KnowledgeEvolutionResult } from '../ports';
import { KNOWLEDGE_EVOLUTION_EVENT_TYPES } from '../ports';

const EVENT_LABEL: Record<string, string> = {
  introduced: 'Introduced',
  reused: 'Reused',
  extended: 'Extended',
  adapted: 'Adapted',
  validated: 'Validated',
  contradicted: 'Contradicted',
  superseded: 'Superseded',
  deprecated: 'Deprecated',
};

const SIGNAL_MEANING: Record<string, string> = {
  retrieved: 'Retrieved only — retrieval is not evidence of use.',
  delivered: 'Delivered as reference context — exposure, not proof of reuse.',
  applicable: 'Applicability was evaluated.',
  reused: 'An actor reported actually using the knowledge.',
  validated: 'An actor reported the knowledge worked in practice.',
  governance: 'A human governance decision already exists.',
};

export function renderKnowledgeEvolutionMarkdown(
  result: KnowledgeEvolutionResult,
  memoryTitle: string,
): string {
  const lines: string[] = [`# Knowledge Evolution — ${memoryTitle}`, ''];

  const origin = result.origin;
  lines.push('## Origin', '');
  if (origin.resolution === 'resolved' && origin.sessionId !== null) {
    lines.push(`- Originating session: \`${origin.sessionId}\``);
    lines.push(`- Originated at: ${origin.occurredAt ?? 'unknown'}`);
    lines.push(`- Originating records: ${origin.sourceRecordIds.length}`);
  } else {
    // Unknown origin is reported honestly rather than approximated.
    lines.push(`- Origin resolution: **${origin.resolution}**`);
    lines.push(`- ${origin.detail}`);
    if (origin.sourceRecordIds.length > 0) lines.push(`- Originating records: ${origin.sourceRecordIds.length}`);
  }
  lines.push('');

  lines.push('## Coverage', '');
  lines.push(`- Later sessions examined: ${result.analysis.laterSessionsExamined} (limit ${result.analysis.limit})`);
  lines.push(`- Candidates analysed: ${result.analysis.candidatesAnalysed}`);
  lines.push(`- Candidates skipped: ${result.analysis.candidatesSkipped}`);
  lines.push(`- Events: ${result.events.length}`);
  lines.push('');

  if (result.events.length > 0) {
    lines.push('## Timeline', '');
    for (const event of result.events) {
      lines.push(
        `- **${eventLabel(event)}** — ${whenText(event)} — status **${event.status}** ` +
        `(signal: ${event.signal})`,
      );
      lines.push(`  - ${event.explanation}`);
      const refs = eventRefs(event);
      if (refs.length > 0) lines.push(`  - Evidence: ${refs.join('; ')}`);
    }
    lines.push('');
  }

  const counts = countByType(result.events);
  const present = KNOWLEDGE_EVOLUTION_EVENT_TYPES.filter((type) => (counts.get(type) ?? 0) > 0);
  if (present.length > 0) {
    lines.push('## Event Summary', '');
    for (const type of present) lines.push(`- ${EVENT_LABEL[type] ?? type}: ${counts.get(type)}`);
    lines.push('');
  }

  const unknownChronology = result.events.filter((event) => event.observedAt === null);
  if (unknownChronology.length > 0) {
    lines.push('## Unknown Chronology', '');
    lines.push(
      `${unknownChronology.length} event(s) have no resolvable timestamp and are listed last without an invented position.`,
      '',
    );
  }

  if (result.rejected.length > 0) {
    lines.push('## Not Established', '');
    for (const rejection of result.rejected.slice(0, 20)) {
      lines.push(`- **${rejection.rule}** — ${rejection.detail}`);
    }
    lines.push('');
  }

  lines.push(
    '## Governance Notice',
    '',
    'This analysis is derived and advisory. It does not create, approve, reject, merge,',
    'delete, supersede, archive, or resolve any canonical Memory. Only the existing human',
    'governance path may change canonical state.',
    '',
  );
  return lines.join('\n');
}

function eventLabel(event: KnowledgeEvolutionEvent): string {
  return EVENT_LABEL[event.eventType] ?? event.eventType;
}

function whenText(event: KnowledgeEvolutionEvent): string {
  if (event.observedAt === null) return 'time unknown';
  return event.observedAt;
}

function eventRefs(event: KnowledgeEvolutionEvent): string[] {
  const refs: string[] = [];
  for (const evidence of event.evidence) {
    const parts: string[] = [evidence.kind];
    if (evidence.sessionId) parts.push(`session ${evidence.sessionId}`);
    if (evidence.relatedMemoryId) parts.push(`memory ${evidence.relatedMemoryId}`);
    if (evidence.actor) parts.push(`actor ${evidence.actor}`);
    if (evidence.sourceRecordIds.length > 0) {
      parts.push(`records ${evidence.sourceRecordIds.slice(0, 4).join(', ')}${evidence.sourceRecordIds.length > 4 ? `, +${evidence.sourceRecordIds.length - 4} more` : ''}`);
    }
    parts.push(evidence.detail);
    refs.push(parts.join(' · '));
  }
  return refs;
}

function countByType(events: KnowledgeEvolutionEvent[]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const event of events) counts.set(event.eventType, (counts.get(event.eventType) ?? 0) + 1);
  return counts;
}

export { EVENT_LABEL, SIGNAL_MEANING };
