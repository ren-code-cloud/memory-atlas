import type {
  CuratedSessionRecord,
  CuratedSession,
  SessionUnderstandingPort,
  TopicProposal,
} from '../../application/ports';

export const MOCK_UNDERSTANDING_PROVIDER = 'mock-structural';

export class MockSessionUnderstandingProvider implements SessionUnderstandingPort {
  readonly identity = { provider: MOCK_UNDERSTANDING_PROVIDER };

  async understandSession(
    session: CuratedSession,
    options: { promptVersion: string },
  ): Promise<{
    topics: TopicProposal[];
    meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
  }> {
    const startedAt = Date.now();
    const topics: TopicProposal[] = [];
    let current: CuratedSessionRecord[] = [];

    const flush = (): void => {
      if (current.length === 0) return;
      const firstContent = current[0].content.trim();
      const supportingRecordIds = current.map((record) => record.id);
      topics.push({
        title: `Topic: ${truncate(firstContent, 60)}${firstContent.length > 60 ? '…' : ''}`,
        summary: `Evidence-backed reconstruction of ${current.length} curated record${current.length === 1 ? '' : 's'} from session ${session.sessionId}.`,
        whyDiscussed: truncate(current.find((record) => record.author === 'human')?.content ?? firstContent, 500),
        whyNeeded: matchingClaim(current, /must|required|needs? to|because|so that/i, 'The session states why the work matters: '),
        whyImportant: matchingClaim(current, /reusable|rule|constraint|architecture|decision|root cause/i, 'The topic carries durable engineering significance: '),
        knowledge: buildKnowledge(current),
        supportingRecordIds,
        confidence: 0.5,
      });
      current = [];
    };

    for (const record of session.records) {
      if (record.author === 'human' && current[current.length - 1]?.author === 'agent') flush();
      current.push(record);
    }
    flush();

    return {
      topics,
      meta: {
        provider: this.identity.provider,
        model: 'mock-topic-knowledge-v2',
        promptVersion: options.promptVersion,
        durationMs: Date.now() - startedAt,
      },
    };
  }
}

interface RawClaim {
  statement: string;
  epistemicStatus: 'fact' | 'inference' | 'unknown';
  evidenceRecordIds: string[];
}

function buildKnowledge(records: CuratedSessionRecord[]): Record<string, unknown> {
  const context = records.slice(0, 6).map((record) => fact(
    `Record #${record.sequence} from ${record.author}: ${truncate(record.content, 500)}`,
    record.id,
  ));
  const problemRecords = matching(records, /bug|error|fail|failed|issue|problem|crash|not found/i);
  const rootCauseRecords = matching(records, /root cause|caused by|because/i);
  const requirementRecords = matching(records, /must|required|needs? to|requirement/i);
  const constraintRecords = matching(records, /must|only|constraint|cannot|backward compat|forbidden/i);
  const investigationRecords = records.filter((record) => record.author === 'agent');
  const findings = investigationRecords.length > 0 ? investigationRecords : records;
  const implementationRecords = matching(records, /implement|added|changed|created|fixed|updated|modified|migrated/i);
  const validationRecords = matching(records, /test|verified|validated|confirmed|passed/i);
  const decisionRecords = matching(records, /decided|chose|agreed|will use|must use|adopted/i);
  const optionRecords = matching(records, /option|alternative|instead|trade-?off/i);
  const lessonRecords = matching(records, /learned|lesson|next time|should have/i);
  const unresolvedRecords = matching(records, /\?|unclear|unknown|todo|not resolved|still pending/i);
  const outcomeRecords = matching(records, /fixed|resolved|completed|implemented|verified|passed|unresolved|still pending/i);
  const intentEvidence = records.find((record) => record.author === 'human') ?? records[0];
  const reusable = [
    ...findings.slice(0, 4).map((record) => fact(`Reusable finding: ${truncate(record.content, 400)}`, record.id)),
    ...requirementRecords.slice(0, 3).map((record) => fact(`Reusable requirement: ${truncate(record.content, 400)}`, record.id)),
  ];
  return {
    topicType: detectTopicType(records),
    intent: fact(`The session worked on ${truncate(intentEvidence.content, 500)}`, intentEvidence.id),
    context,
    ...(problemRecords.length === 0 ? {} : {
      problem: fact(`A problem was reported: ${truncate(problemRecords[0].content, 600)}`, ...problemRecords.map((record) => record.id)),
    }),
    ...(rootCauseRecords.length === 0 ? {} : {
      rootCause: fact(`The session explicitly linked a cause: ${truncate(rootCauseRecords[0].content, 600)}`, ...rootCauseRecords.map((record) => record.id)),
    }),
    requirements: requirementRecords.map((record) => fact(`Requirement: ${truncate(record.content, 500)}`, record.id)),
    constraints: constraintRecords.map((record) => fact(`Constraint: ${truncate(record.content, 500)}`, record.id)),
    investigation: investigationRecords.map((record) => fact(`Investigation examined: ${truncate(record.content, 500)}`, record.id)),
    findings: findings.map((record) => fact(`Finding: ${truncate(record.content, 600)}`, record.id)),
    optionsConsidered: optionRecords.map((record) => ({
      description: truncate(record.content, 600),
      disposition: 'undecided',
      evidenceRecordIds: [record.id],
    })),
    decisions: decisionRecords.map((record) => ({
      statement: `Decision recorded: ${truncate(record.content, 600)}`,
      epistemicStatus: 'fact',
      rationale: matchingClaim([record], /because|so that|to ensure/i, 'Rationale: '),
      ...(/instead of|rather than|alternative/i.test(record.content) ? { alternatives: ['An alternative approach was mentioned in the same record.'] } : {}),
      evidenceRecordIds: [record.id],
    })),
    implementation: implementationRecords.map((record) => fact(`Implementation evidence: ${truncate(record.content, 600)}`, record.id)),
    validation: validationRecords.map((record) => fact(`Validation evidence: ${truncate(record.content, 600)}`, record.id)),
    outcomes: outcomeRecords.map((record) => ({
      statement: `Outcome evidence: ${truncate(record.content, 600)}`,
      state: /verified|passed/i.test(record.content) ? 'verified' : /unresolved|still pending/i.test(record.content) ? 'unresolved' : 'completed',
      epistemicStatus: 'fact',
      evidenceRecordIds: [record.id],
    })),
    lessons: lessonRecords.map((record) => fact(`Lesson: ${truncate(record.content, 500)}`, record.id)),
    reusableKnowledge: reusable,
    unresolved: unresolvedRecords.map((record) => ({
      statement: `Unresolved: ${truncate(record.content, 500)}`,
      epistemicStatus: 'unknown',
      evidenceRecordIds: [record.id],
    })),
  };
}

function detectTopicType(records: CuratedSessionRecord[]): string {
  const text = records.map((record) => record.content).join(' ');
  if (/\b(bug|error|fail|crash|issue)\b/i.test(text)) return 'problem';
  if (/\b(decided|chose|agreed)\b/i.test(text)) return 'decision';
  if (/\b(test|verified|validation)\b/i.test(text)) return 'validation';
  if (/\b(implemented|added|changed|migrated)\b/i.test(text)) return 'implementation';
  if (/\b(architecture|design)\b/i.test(text)) return 'architecture';
  return 'investigation';
}

function matching(records: CuratedSessionRecord[], pattern: RegExp): CuratedSessionRecord[] {
  return records.filter((record) => pattern.test(record.content));
}

function matchingClaim(records: CuratedSessionRecord[], pattern: RegExp, prefix: string): string | undefined {
  const record = records.find((entry) => pattern.test(entry.content));
  return record === undefined ? undefined : `${prefix}${truncate(record.content, 400)}`;
}

function fact(statement: string, ...evidenceRecordIds: string[]): RawClaim {
  return { statement, epistemicStatus: 'fact', evidenceRecordIds: [...new Set(evidenceRecordIds)] };
}

function truncate(value: string, maxChars: number): string {
  const collapsed = value.replace(/\s+/g, ' ').trim();
  return collapsed.length <= maxChars ? collapsed : `${collapsed.slice(0, maxChars)}…`;
}
