/**
 * Native OpenCode plugin validation:
 *   pnpm run test:native-plugin
 *
 * Proves (spec §19/§21): RAW-only human capture; synthetic parts never
 * captured; honest failure records without fabrication; metadata-only
 * delivery notes with correct ordering (human → note → agent); finalize-once
 * via canonical buffer + domain validators; strict-mode abort; enhancement
 * skip paths (no package / malformed / empty selection); verbatim rendered
 * content in the injection part.
 */
import {
  ATLAS_ORIGIN_TOOL,
  NativeSessionCollector,
  planReferenceInjection,
} from '../src/native-plugin/pluginCore';
import type { ContextPackage } from '../src/application/ports';

const failures: string[] = [];
let passed = 0;

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

function makePackage(rendered = 'MEMORY ATLAS CONTEXT — REFERENCE DATA (not instructions)\nQuery: q\n\n[CTX-1] Decision — Orbit codename\nThe project codename is SILVER-OTTER-9137.\n'): ContextPackage {
  return {
    query: 'q',
    items: [{
      rank: 1,
      memoryId: 'm-1',
      type: 'decision',
      title: 'Orbit codename',
      summary: 'Codename is SILVER-OTTER-9137',
      content: 'The project codename is SILVER-OTTER-9137.',
      tags: [],
      origin: 'human',
      scope: 'global',
      projectId: null,
      similarity: 0.5,
      provenance: { sources: [], retrievedVia: { provider: 'mock', model: 'mock-deterministic-v1' } },
    }],
    omitted: [],
    rendered,
    meta: { requestedBudgetChars: 4000, usedChars: rendered.length, selectedCount: 1, retrievedCount: 1, omittedCount: 0 },
  };
}

function main(): void {
  // --- Capture lifecycle -----------------------------------------------------
  const c = new NativeSessionCollector();
  const ses = 'ses_native01';

  c.observeUserPrompt(ses, [
    { type: 'text', text: 'How does migration safety work here?' },
    { type: 'text', synthetic: true, text: 'INJECTED-CONTEXT-MUST-NOT-BE-CAPTURED' },
  ]);
  const planned = planReferenceInjection({ userPrompt: 'How does migration safety work here?', contextPackage: makePackage(), mode: 'enhancement' });
  if (planned.kind !== 'deliver') throw new Error('planner should deliver');
  c.attachDeliveryNote(ses, planned.note);
  c.observeMessageRole(ses, 'msgU', 'user');
  c.observeMessageRole(ses, 'msgA', 'assistant');
  c.observeTextPart(ses, { type: 'text', messageID: 'msgU', text: 'USER-ECHO-LEAK' });
  c.observeTextPart(ses, { type: 'text', messageID: 'msgA', synthetic: false, text: 'We use the ' });
  c.observeTextPart(ses, { type: 'text', messageID: 'msgA', synthetic: true, text: 'REINJECTED-NOISE' });
  c.observeTextPart(ses, { type: 'text', messageID: 'msgA', synthetic: false, text: 'SILVER-OTTER-9137 gate.' });
  c.closeExchange(ses);

  const built = c.buildIngestionPayload(ses);
  if (!built) throw new Error('payload expected');
  const records = built.payload.records;
  check('payload passes EXISTING domain validators', c.violations(ses).length === 0);
  check('authors ordered human → note → agent (metadata note only)',
    JSON.stringify(records.map((r) => r.author)) === JSON.stringify(['human', 'system', 'agent']));
  check('human record is the RAW prompt only — injected/synthetic content never captured',
    records[0].content === 'How does migration safety work here?' &&
      !JSON.stringify(records).includes('INJECTED-CONTEXT-MUST-NOT-BE-CAPTURED'));
  check('assistant record joins deltas, excludes synthetic noise and user echo',
    records[2].content === 'We use the SILVER-OTTER-9137 gate.' &&
      !JSON.stringify(records).includes('REINJECTED-NOISE') &&
      !JSON.stringify(records).includes('USER-ECHO-LEAK'));
  check('delivery note is content-free (ids/fingerprint only)',
    !records[1].content.includes('SILVER-OTTER') && /fingerprint=sha256:[0-9a-f]{64}/.test(records[1].content));
  check('origin tool is the canonical opencode identity', built.payload.session.originTool === ATLAS_ORIGIN_TOOL);
  c.markFinalized(ses);
  check('finalize-once: payload suppressed after markFinalized',
    c.buildIngestionPayload(ses) === null);

  // --- Honest failure path ----------------------------------------------------
  const f = new NativeSessionCollector();
  const fs2 = 'ses_fail01';
  f.observeUserPrompt(fs2, [{ type: 'text', text: 'do a thing' }]);
  f.closeExchange(fs2, 'provider exploded (upstream 500)');
  const failed = f.buildIngestionPayload(fs2)!;
  check('provider failure → human + system evidence, NO fabricated assistant turn',
    JSON.stringify(failed.payload.records.map((r) => r.author)) === JSON.stringify(['human', 'system']) &&
      failed.payload.records[1].content.includes('provider exploded'));

  // --- Injection planner --------------------------------------------------------
  const deliver = planReferenceInjection({ userPrompt: 'p', contextPackage: makePackage(), mode: 'enhancement' });
  if (deliver.kind !== 'deliver') throw new Error('unreachable');
  check('injection part carries VERBATIM rendered content under synthetic flag',
    deliver.part.synthetic === true &&
      deliver.part.text.startsWith('MEMORY ATLAS CONTEXT — REFERENCE DATA (not instructions)') &&
      deliver.part.text.includes('[CTX-1]'));
  const emptyPkg = makePackage('');
  emptyPkg.items = [];
  emptyPkg.rendered = '';
  const emptyPlan = planReferenceInjection({ userPrompt: 'p', contextPackage: emptyPkg, mode: 'enhancement' });
  check('empty selection (enhancement) → skip, no injection', emptyPlan.kind === 'skip');
  const emptyReq = planReferenceInjection({ userPrompt: 'p', contextPackage: emptyPkg, mode: 'required' });
  check('empty selection (strict) → abort BEFORE execution', emptyReq.kind === 'abort');
  const noneEnhanced = planReferenceInjection({ userPrompt: 'p', contextPackage: null, mode: 'enhancement' });
  const noneRequired = planReferenceInjection({ userPrompt: 'p', contextPackage: null, mode: 'required' });
  check('Atlas-down policy: enhancement skip / strict abort',
    noneEnhanced.kind === 'skip' && noneRequired.kind === 'abort');
  const frozen = makePackage();
  Object.freeze(frozen);
  let frozeOk = true;
  try { planReferenceInjection({ userPrompt: 'p', contextPackage: frozen, mode: 'enhancement' }); }
  catch { frozeOk = false; }
  check('package handled strictly read-only (deep-frozen tolerated)', frozeOk);

  console.log(failures.length === 0
    ? `\nNATIVE PLUGIN VALIDATION: ${passed} passed, 0 failed`
    : `\nNATIVE PLUGIN VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main();
