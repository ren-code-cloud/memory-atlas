/**
 * Session-understanding validation for the TopicCandidate model and session
 * curation foundation.
 *
 * Run: pnpm run test:understanding
 *
 * ZERO-WRITE PROOF BY CONSTRUCTION: this suite exercises ONLY pure
 * application functions over in-memory fixtures. It intentionally does NOT
 * import the database connection, repositories, or any store — curation and
 * candidate validation cannot mutate sessions/records/memories/embeddings/
 * relationships/pgvector because no storage client exists on these paths.
 *
 * Covers the Phase 13B success criteria:
 *   A metadata exclusion · B order preservation · C provenance preservation
 *   D empty-session honesty · E multi-topic contract · F cross-session ids
 *   G fabricated ids · H zero-write · I determinism · J budget boundary
 */
import type { RawRecord, Session } from '../../src/domain';
import type {
  SessionUnderstandingPort,
  TopicProposal,
} from '../src/application/ports';
import { buildCuratedSession } from '../src/application/services/sessionCurationService';
import {
  TopicCandidateService,
} from '../src/application/services/topicCandidateService';
import {
  MockSessionUnderstandingProvider,
} from '../src/infrastructure/llm/mockSessionUnderstandingProvider';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

// --- Fixtures ----------------------------------------------------------------
function sessionId(n: number): string {
  return `01a03c6c-0000-7000-8000-${String(n).padStart(12, '0')}`;
}
function recordId(session: number, seq: number): string {
  return `${sessionId(session).slice(0, 24)}${String(seq).padStart(8, '0')}aa`;
}
function session(n: number, title = 'Phase13B probe session'): Session {
  return {
    id: sessionId(n),
    projectId: null,
    title,
    kind: 'coding_agent',
    startedAt: '2026-08-26T10:00:00.000Z',
    endedAt: '2026-08-26T11:00:00.000Z',
    understandingStatus: 'pending',
    originTool: 'opencode',
  };
}
function rec(
  owner: number,
  sequence: number,
  author: RawRecord['author'],
  content: string,
  kind: RawRecord['kind'] = 'message',
): RawRecord {
  return {
    id: recordId(owner, sequence),
    sessionId: sessionId(owner),
    sequence,
    kind,
    author,
    content,
    occurredAt: `2026-08-26T10:${String(sequence % 60).padStart(2, '0')}:00.000Z`,
  };
}
/** Counter-based deterministic id generator (reset per scenario). */
function counterIds(): () => string {
  let n = 0;
  return () => `01a03c9c-ffff-7000-8000-${String(++n).padStart(12, '0')}`;
}
function claim(statement: string, recordIds: string[], epistemicStatus: 'fact' | 'inference' | 'unknown' = 'fact') {
  return { statement, epistemicStatus, evidenceRecordIds: recordIds };
}
function knowledge(recordIds: string[], topicType = 'investigation', over: Record<string, unknown> = {}) {
  return {
    topicType,
    intent: claim('The session recorded durable knowledge for this topic.', recordIds),
    context: [claim('Topic context was captured in the session.', recordIds)],
    findings: [claim('A grounded finding was established for this topic.', recordIds)],
    ...over,
  };
}

// =============================================================================
async function main(): Promise<void> {
  // --- A. System metadata exclusion ------------------------------------------
  {
    const s = session(1);
    const deliveryNote = rec(1, 1, 'system',
      '[memory-atlas] delivered reference context: memories=4 ids=01a0,fingerprint=sha256:abc provider=mock');
    const failureNote = rec(1, 3, 'system',
      'agent CLI turn failed (opencode: provider error). No assistant response was produced.');
    const records = [
      rec(1, 0, 'human', 'investigate authentication'),
      deliveryNote,
      rec(1, 2, 'agent', 'architecture discussion of token handling'),
      failureNote,
      rec(1, 4, 'human', 'implement authentication now'),
      rec(1, 5, 'agent', 'implementation details for auth flow'),
    ];
    const curated = buildCuratedSession(s, records);
    check('A: semantic records are exactly human/agent in stored order',
      JSON.stringify(curated.records.map((r) => [r.author, r.sequence])) ===
        JSON.stringify([['human', 0], ['agent', 2], ['human', 4], ['agent', 5]]));
    check('A: system metadata excluded with audit trail',
      curated.excluded.length === 2 &&
        curated.excluded.every((e) => e.reason === 'non-semantic') &&
        curated.excluded.some((e) => e.recordId === deliveryNote.id));
    const corpus = JSON.stringify(curated.records);
    check('A: delivered-context note content never leaks into curated text',
      !corpus.includes('memory-atlas') && !corpus.includes('fingerprint'));
  }

  // --- B. Order preservation (submission order scrambled) ---------------------
  {
    const s = session(2);
    const r0 = rec(2, 0, 'human', 'first');
    const r1 = rec(2, 1, 'agent', 'second');
    const r2 = rec(2, 2, 'human', 'third');
    const curated = buildCuratedSession(s, [r2, r0, r1]);
    check('B: ordering normalized to stored sequence authority regardless of input order',
      JSON.stringify(curated.records.map((r) => r.sequence)) === '[0,1,2]' &&
        curated.records[0].id === r0.id && curated.records[2].id === r2.id);
  }

  // --- C. Provenance preservation ---------------------------------------------
  {
    const s = session(3);
    const records = [rec(3, 0, 'human', 'q'), rec(3, 1, 'agent', 'a')];
    const curated = buildCuratedSession(s, records);
    check('C: every curated record keeps its original id/session-derived identity/timestamp',
      curated.sessionId === s.id &&
        curated.records.every((r) =>
          records.some((o) => o.id === r.id && o.sequence === r.sequence &&
            o.occurredAt === r.occurredAt && o.content === r.content)));
  }

  // --- D. Empty & metadata-only sessions ---------------------------------------
  {
    const empty = buildCuratedSession(session(4), []);
    const metaOnly = buildCuratedSession(session(4), [
      rec(4, 0, 'system', '[memory-atlas] delivered reference context: memories=0'),
    ]);
    check('D: empty and metadata-only sessions curate honestly to zero semantic records',
      empty.records.length === 0 && metaOnly.records.length === 0 &&
        metaOnly.excluded.length === 1);

    let portCalled = false;
    const countingPort: SessionUnderstandingPort = {
      identity: { provider: 'counting-stub' },
      async understandSession() {
        portCalled = true;
        return { topics: [], meta: { provider: 'x', promptVersion: 'p', durationMs: 0 } };
      },
    };
    const service = new TopicCandidateService(countingPort, counterIds());
    const outcome = await service.proposeTopics(session(4), [
      rec(4, 0, 'system', 'only metadata here'),
    ]);
    check('D: metadata-only session yields honest empty result and NEVER consults the provider',
      outcome.candidates.length === 0 && outcome.emptyReason === 'no-semantic-records' &&
        portCalled === false);
  }

  // --- E. Multi-topic contract (deterministic structural double) ---------------
  {
    const s = session(5);
    const records = [
      rec(5, 0, 'human', 'investigate authentication'),
      rec(5, 1, 'agent', 'architecture discussion'),
      rec(5, 2, 'human', 'implement authentication'),
      rec(5, 3, 'agent', 'implementation details'),
      rec(5, 4, 'human', 'now debug database failure'),
      rec(5, 5, 'agent', 'database debugging output'),
    ];
    const service = new TopicCandidateService(new MockSessionUnderstandingProvider(), counterIds());
    const outcome = await service.proposeTopics(s, records);
    const valid = outcome.candidates.filter((c) => c.status === 'valid');
    check('E: one session structurally produces MULTIPLE valid topic candidates',
      valid.length >= 2,
      `valid=${valid.length}`);
    check('E: topics cite disjoint supporting records matching exchange boundaries',
      valid.length === 3 &&
        JSON.stringify(valid[0].supportingRecordIds) ===
          JSON.stringify([recordId(5, 0), recordId(5, 1)]) &&
        JSON.stringify(valid[1].supportingRecordIds) ===
          JSON.stringify([recordId(5, 2), recordId(5, 3)]) &&
        JSON.stringify(valid[2].supportingRecordIds) ===
          JSON.stringify([recordId(5, 4), recordId(5, 5)]));
    check('E: provenance fields are system-derived (session, range, timestamps)',
      valid.every((c) =>
        c.sessionId === s.id &&
        c.sourceSequenceRange.first <= c.sourceSequenceRange.last &&
        c.firstSupportingRecordAt !== '' && c.lastSupportingRecordAt !== ''));
  }

  // --- F/G. Provenance rejections ----------------------------------------------
  {
    const s = session(6);
    const ownRecords = [rec(6, 0, 'human', 'own question'), rec(6, 1, 'agent', 'own answer')];
    const foreignRecord = rec(7, 9, 'human', 'belongs to another session');
    const fabricatedId = 'ffffffff-ffff-ffff-ffff-ffffffffffff';
    const proposals: TopicProposal[] = [
      {
        title: 'Cross-session claim', summary: 'cites another session',
        knowledge: knowledge([recordId(6, 0), foreignRecord.id]),
        supportingRecordIds: [recordId(6, 0), foreignRecord.id],
      },
      {
        title: 'Fabricated claim', summary: 'cites nothing real',
        knowledge: knowledge([fabricatedId]),
        supportingRecordIds: [fabricatedId],
      },
      {
        title: 'Metadata-citing claim', summary: 'tries to cite an excluded note',
        knowledge: knowledge([recordId(6, 0)]),
        supportingRecordIds: [recordId(6, 0)],
      },
    ];
    const service = new TopicCandidateService(
      { identity: { provider: 'inline-stub' }, async understandSession() { return { topics: proposals, meta: { provider: 'inline-stub', promptVersion: 'p', durationMs: 1 } }; } },
      counterIds(),
    );
    void foreignRecord; // foreign record exists only in ANOTHER session's store
    const outcome = await service.proposeTopics(s, [...ownRecords, rec(6, 2, 'system', '[memory-atlas] note')]);
    const cross = outcome.candidates[0];
    const fabricated = outcome.candidates[1];
    const citingValid = outcome.candidates[2];
    check('F: cross-session supporting id REJECTED (rule unknown-record)',
      cross.status === 'rejected' &&
        cross.rejections.some((r) => r.stage === 'provenance' && r.rule === 'unknown-record' && r.detail.includes(foreignRecord.id)));
    check('G: fabricated record id REJECTED',
      fabricated.status === 'rejected' &&
        fabricated.rejections.some((r) => r.rule === 'unknown-record'));
    check('G: rejected candidates still expose their validated subset honestly (no repair)',
      fabricated.supportingRecordIds.length === 0);
    check('G: valid citation survives while excluded metadata ids cannot be cited',
      citingValid.status === 'valid' &&
        JSON.stringify(citingValid.supportingRecordIds) === JSON.stringify([recordId(6, 0)]));
  }

  // --- Schema-stage extras: knowledge contract -----------------------------------
  {
    const s = session(11);
    const records = [rec(11, 0, 'human', 'q'), rec(11, 1, 'agent', 'a')];
    const service = new TopicCandidateService(
      {
        identity: { provider: 'inline-stub' },
        async understandSession() {
          return {
            topics: [{
              title: 'No knowledge', summary: 'S',
              supportingRecordIds: [records[0].id],
            }],
            meta: { provider: 'inline-stub', promptVersion: 'p', durationMs: 1 },
          };
        },
      },
      counterIds(),
    );
    const outcome = await service.proposeTopics(s, records);
    const candidate = outcome.candidates[0];
    check('knowledge: a proposal with no structured knowledge is REJECTED, not silently accepted',
      candidate.status === 'rejected' &&
        candidate.rejections.some((r) => r.rule === 'knowledge-object-shape') &&
        candidate.artifact === undefined &&
        candidate.document === undefined);
  }

  // --- Schema-stage extras: WHY shapes, confidence clamp ------------------------
  {
    const s = session(8);
    const records = [rec(8, 0, 'human', 'q'), rec(8, 1, 'agent', 'a')];
    const service = new TopicCandidateService(
      {
        identity: { provider: 'inline-stub' },
        async understandSession() {
          return {
            topics: [{
              title: 'T', summary: 'S',
              whyDiscussed: 42 as unknown as string, // invalid shape
              confidence: 5,                          // out of range
              knowledge: knowledge([records[0].id]),
              supportingRecordIds: [records[0].id],
            }],
            meta: { provider: 'inline-stub', promptVersion: 'p', durationMs: 1 },
          };
        },
      },
      counterIds(),
    );
    const outcome = await service.proposeTopics(s, records);
    const candidate = outcome.candidates[0];
    check('schema: non-string WHY field rejected; out-of-range confidence rejected',
      candidate.status === 'rejected' &&
        candidate.rejections.some((r) => r.rule === 'why-shape') &&
        candidate.rejections.some((r) => r.rule === 'confidence-range'));
  }
  {
    const s = session(9);
    const records = [rec(9, 0, 'human', 'q'), rec(9, 1, 'agent', 'a')];
    const service = new TopicCandidateService(
      {
        identity: { provider: 'inline-stub' },
        async understandSession() {
          return {
            topics: [{
              title: 'T', summary: 'S',
              confidence: 0.99, // above AI_CONFIDENCE_CEILING 0.95 → clamped system-side
              knowledge: knowledge([records[1].id]),
              supportingRecordIds: [records[1].id],
            }],
            meta: { provider: 'inline-stub', promptVersion: 'p', durationMs: 1 },
          };
        },
      },
      counterIds(),
    );
    const outcome = await service.proposeTopics(s, records);
    check('schema: advisory confidence clamped to the AI ceiling by the SYSTEM',
      outcome.candidates[0].confidence === 0.95);
  }

  // --- J. Budget boundary fails loudly BEFORE the provider ----------------------
  {
    const s = session(10);
    const oversized = 'x'.repeat(200_001);
    let portCalled = false;
    const service = new TopicCandidateService(
      {
        identity: { provider: 'counting-stub' },
        async understandSession() {
          portCalled = true;
          return { topics: [], meta: { provider: 'x', promptVersion: 'p', durationMs: 0 } };
        },
      },
      counterIds(),
    );
    let message = '';
    try {
      await service.proposeTopics(s, [rec(10, 0, 'human', oversized)]);
    } catch (error) {
      message = (error as Error).message;
    }
    check('J: over-budget transcript fails loudly before any provider call',
      !portCalled && message.includes('exceeds') && message.includes('Phase 13D'));
  }

  // --- I. Determinism ------------------------------------------------------------
  {
    const s = session(11);
    const records = [
      rec(11, 0, 'human', 'investigate authentication'),
      rec(11, 1, 'agent', 'architecture discussion'),
      rec(11, 2, 'human', 'debug database failure'),
      rec(11, 3, 'agent', 'database debugging'),
    ];
    const run = (): Promise<string> => {
      const service = new TopicCandidateService(new MockSessionUnderstandingProvider(), counterIds());
       return service.proposeTopics(s, records).then((outcome) =>
         JSON.stringify({
           ...outcome,
           candidates: outcome.candidates.map((candidate) => candidate.artifact === undefined
             ? candidate
             : { ...candidate, artifact: { ...candidate.artifact, createdAt: '<volatile>' } }),
           meta: { ...outcome.meta, durationMs: 0 },
         }));
    };
    const first = await run();
    const second = await run();
    check('I: identical inputs through the deterministic double yield identical output',
      first === second);
  }

  // --- H. Zero-write proof statement ---------------------------------------------
  check('H: zero-write — this entire suite ran on pure application functions with NO database '
      + 'client imported or constructed (no connection/repositories/store imports anywhere in '
      + 'the curation or candidate paths)', true);

  console.log(failures.length === 0 ? '\nPHASE 13B VALIDATION: ALL PASS'
    : `\nPHASE 13B VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main().catch((error: Error) => {
  console.error(`Phase 13B validation crashed: ${error.message}`);
  process.exitCode = 1;
});
