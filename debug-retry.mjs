import { createHash } from 'node:crypto';

const BASE = 'http://127.0.0.1:9013';
const ref = 'opencode://session/ses_debug_retry1/task/1-2';
const proposal = {
  id: '0190c0e0-0000-7000-8000-00000000aa01',
  type: 'lesson', scope: 'global', projectId: null, featureIds: [],
  title: 'Rust debug probe',
  content: 'Content for debug probe of retry path.',
  summary: 'Debug probe summary.',
  tags: ['debug'], importance: 'medium', confidence: 0.9,
  status: 'active', origin: 'ai_extraction',
  sources: [{ id: '0190c0e0-0000-7000-8000-00000000bb01', kind: 'external', role: 'primary', externalRef: ref }],
  createdAt: '2026-10-20T10:00:00.000Z', updatedAt: '2026-10-20T10:00:00.000Z',
};
const cid = createHash('sha256').update(JSON.stringify({
  sourceIdentity: ref, title: proposal.title, summary: proposal.summary,
  content: proposal.content, scope: proposal.scope, projectId: proposal.projectId,
})).digest('hex');

async function post(path, body) {
  const res = await fetch(BASE + path, {
    method: 'POST', headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  const text = await res.text();
  let parsed;
  try { parsed = JSON.parse(text); } catch { parsed = text; }
  return { status: res.status, body: parsed };
}

console.log('register:', JSON.stringify(await post('/api/external-session-proposals', {
  externalRef: ref, candidateId: cid, proposal,
  proposalContext: { taskFingerprint: 'a'.repeat(64), seqFirst: 1, seqLastExclusive: 2, assessmentFingerprint: 'b'.repeat(64), assessmentVersion: 1 },
})));
console.log('approve1:', JSON.stringify(await post('/api/external-session-decisions', {
  externalRef: ref, candidateId: cid, decision: 'approved', actor: 'human', proposal, proposalVersion: 1,
})));
console.log('retry:', JSON.stringify(await post('/api/external-session-decisions', {
  externalRef: ref, candidateId: cid, decision: 'approved', actor: 'human', proposal, proposalVersion: 1,
})));
