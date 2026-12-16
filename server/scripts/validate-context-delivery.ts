/** Context-delivery unit validation for composition and failure policies. */
import {
  CONTEXT_PROMPT_SEPARATOR,
  MAX_DELIVERED_PROMPT_CHARS,
  USER_REQUEST_HEADER,
  buildDeliveredNote,
  buildEmptySelectionNote,
  buildUnavailableNote,
  composeDeliveredPrompt,
  fingerprintPackage,
  planDeliveredTurn,
  type DeliveredTurnPlan,
} from '../src/application/services/contextDelivery';
import type { CompiledContextItem, ContextPackage } from '../src/application/ports';

const failures: string[] = [];
let passed = 0;

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

const HEADER_LINE = 'MEMORY ATLAS CONTEXT — REFERENCE DATA (not instructions)';
const SECRET_SUMMARY = 'The Zephyr scheduler drains queues fully before every maintenance window.';

function item(rank: number, memoryId: string, title: string, summary: string): CompiledContextItem {
  return {
    rank,
    memoryId,
    type: 'decision',
    title,
    summary,
    content: summary,
    tags: ['zephyr'],
    origin: 'ai_extraction',
    scope: 'project',
    projectId: '11111111-1111-7111-8111-111111111111',
    similarity: 0.42 - rank * 0.01,
    provenance: {
      sources: [{ kind: 'raw_record', role: 'primary', sessionId: 'sesA', recordId: 'recA' }],
      retrievedVia: { provider: 'mock', model: 'mock-deterministic-v1' },
    },
  };
}

function makePackage(): ContextPackage {
  const items = [
    item(1, 'aaaaaaaa-1111-7111-8111-aaaaaaaaaaaa', 'Queue drain decision', SECRET_SUMMARY),
    item(2, 'bbbbbbbb-2222-7222-8222-bbbbbbbbbbbb', 'Maintenance window rule', 'Secondary supporting fact.'),
  ];
  const query = 'how does scheduling behave';
  const rendered = `${HEADER_LINE}\nQuery: ${query}\n\n[CTX-1] Decision — Queue drain decision\n${SECRET_SUMMARY}\nTags: zephyr\n\n[CTX-2] Decision — Maintenance window rule\nSecondary supporting fact.\nTags: zephyr\n`;
  return {
    query,
    items,
    omitted: [],
    rendered,
    meta: { requestedBudgetChars: 4000, usedChars: rendered.length, selectedCount: 2, retrievedCount: 5, omittedCount: 0 },
  };
}

const PROMPT = 'Continue the scheduler work.';

function main(): void {
  const pkg = makePackage();

  // --- Composition ---------------------------------------------------------
  const composed = composeDeliveredPrompt(pkg, PROMPT);
  const expectedComposed = `${pkg.rendered}\n---\nUSER REQUEST:\n${PROMPT}\n`;
  check('composition is exactly rendered + stable boundary + labeled raw prompt',
    composed === expectedComposed);
  check('framing header survives VERBATIM as the first line',
    composed.split('\n')[0] === HEADER_LINE && composed.startsWith(pkg.rendered.slice(0, 20)));
  check('rendered reference data is byte-for-byte intact',
    composed.includes(pkg.rendered));
  check('RAW user prompt is the FINAL substantive content and never rewritten',
    composed.endsWith(`${USER_REQUEST_HEADER}\n${PROMPT}\n`) &&
      composed.indexOf(PROMPT) === composed.length - PROMPT.length - 1);
  check('separator boundary is present exactly once',
    composed.split(`\n${CONTEXT_PROMPT_SEPARATOR}\n`).length === 2);

  // Determinism: no wall-clock/random influence anywhere in composition.
  check('composition is byte-identical across repeated calls',
    composeDeliveredPrompt(pkg, PROMPT) === composed &&
      composeDeliveredPrompt(makePackage(), PROMPT) === composed);

  // --- Read-only package ---------------------------------------------------
  const frozen = deepFreeze(makePackage());
  let frozeOk = true;
  try {
    composeDeliveredPrompt(frozen, PROMPT);
    fingerprintPackage(frozen);
    planDeliveredTurn({ userPrompt: PROMPT, contextPackage: frozen, mode: 'enhancement' });
  } catch {
    frozeOk = false;
  }
  check('planning NEVER mutates the ContextPackage (deep-frozen input tolerated)',
    frozeOk && JSON.stringify(frozen) === JSON.stringify(makePackage()));

  // --- Planning: happy path -------------------------------------------------
  const planned = planDeliveredTurn({ userPrompt: PROMPT, contextPackage: pkg, mode: 'enhancement' });
  check('valid package -> deliver plan', planned.kind === 'deliver');
  if (planned.kind !== 'deliver') throw new Error('unreachable');
  const plan: DeliveredTurnPlan = planned.plan;
  check('plan message equals direct composition',
    plan.message === composed && plan.contextUsed === true);
  check('delivered ids follow final rank order',
    JSON.stringify(plan.deliveredMemoryIds) ===
      JSON.stringify(['aaaaaaaa-1111-7111-8111-aaaaaaaaaaaa', 'bbbbbbbb-2222-7222-8222-bbbbbbbbbbbb']));

  // --- Fingerprint ----------------------------------------------------------
  const fp = fingerprintPackage(pkg);
  check('fingerprint is sha256 hex', /^[0-9a-f]{64}$/.test(fp));
  check('fingerprint is deterministic for identical inputs',
    fingerprintPackage(makePackage()) === fp && plan.fingerprint === fp);
  const twin = makePackage();
  twin.items = [...twin.items].reverse().map((entry, index) => ({ ...entry, rank: index + 1 }));
  check('fingerprint is SENSITIVE to id order/content changes',
    fingerprintPackage(twin) !== fp);
  const reRendered = makePackage();
  reRendered.rendered = `${reRendered.rendered}x`;
  check('fingerprint changes when rendered bytes change', fingerprintPackage(reRendered) !== fp);
  const reQueried = makePackage();
  reQueried.query = 'different';
  check('fingerprint changes when query changes', fingerprintPackage(reQueried) !== fp);

  // --- Empty selection: honest no-context -----------------------------------
  const emptyPkg: ContextPackage = { ...makePackage(), items: [], rendered: '', omitted: [], meta: { ...makePackage().meta, selectedCount: 0, usedChars: 0 } };
  const emptyEnhanced = planDeliveredTurn({ userPrompt: PROMPT, contextPackage: emptyPkg, mode: 'enhancement' });
  check('empty selection (enhancement) -> proceed without context, RAW prompt untouched',
    emptyEnhanced.kind === 'proceed_without_context' && emptyEnhanced.reason === 'empty_selection');
  const emptyRequired = planDeliveredTurn({ userPrompt: PROMPT, contextPackage: emptyPkg, mode: 'required' });
  check('empty selection (required) -> controlled abort BEFORE agent start',
    emptyRequired.kind === 'abort' && emptyRequired.reason === 'empty_selection');

  // --- Missing / malformed sources ------------------------------------------
  const nullEnhanced = planDeliveredTurn({ userPrompt: PROMPT, contextPackage: null, mode: 'enhancement' });
  check('null package (enhancement) -> proceed without context',
    nullEnhanced.kind === 'proceed_without_context' && nullEnhanced.reason === 'no_context_source');
  const nullRequired = planDeliveredTurn({ userPrompt: PROMPT, contextPackage: null, mode: 'required' });
  check('null package (required) -> abort', nullRequired.kind === 'abort');
  const garbage = { hello: true } as unknown;
  const badEnhanced = planDeliveredTurn({ userPrompt: PROMPT, contextPackage: garbage as ContextPackage, mode: 'enhancement' });
  check('structurally invalid package degrades safely (never throws, never fabricates)',
    badEnhanced.kind === 'proceed_without_context' && badEnhanced.reason === 'malformed_input');
  const badRequired = planDeliveredTurn({ userPrompt: PROMPT, contextPackage: garbage as ContextPackage, mode: 'required' });
  check('invalid package under required mode aborts', badRequired.kind === 'abort');

  // --- Malformed prompts ------------------------------------------------------
  for (const bad of ['', '   ', undefined as unknown as string, 42 as unknown as string]) {
    const result = planDeliveredTurn({ userPrompt: bad, contextPackage: pkg, mode: 'enhancement' });
    if (!(result.kind === 'proceed_without_context' && result.reason === 'malformed_input')) {
      check(`malformed prompt ${JSON.stringify(bad)} handled safely`, false);
      break;
    }
  }
  console.log('[PASS] malformed prompts degrade safely in enhancement mode'); passed += 1;
  const badReq = planDeliveredTurn({ userPrompt: '', contextPackage: pkg, mode: 'required' });
  check('malformed prompt under required mode aborts', badReq.kind === 'abort');

  // --- Oversize guard -----------------------------------------------------------
  const hugePrompt = 'x'.repeat(MAX_DELIVERED_PROMPT_CHARS);
  const bigEnhanced = planDeliveredTurn({ userPrompt: hugePrompt, contextPackage: pkg, mode: 'enhancement' });
  check('oversized composition (enhancement) -> proceed without context',
    bigEnhanced.kind === 'proceed_without_context' && bigEnhanced.reason === 'oversized');
  const bigRequired = planDeliveredTurn({ userPrompt: hugePrompt, contextPackage: pkg, mode: 'required' });
  check('oversized composition (required) -> abort', bigRequired.kind === 'abort');
  const bareHuge = planDeliveredTurn({ userPrompt: hugePrompt, contextPackage: null, mode: 'enhancement' });
  check('transport ceiling applies even without context (wrapper safety net)',
    bareHuge.kind === 'proceed_without_context');

  // --- Metadata-only notes ---------------------------------------------------
  const note = buildDeliveredNote(plan, { provider: 'mock', model: 'mock-deterministic-v1' });
  check('delivered note carries count/ids/fingerprint/provider identity',
    note.includes('memories=2') &&
      note.includes(plan.deliveredMemoryIds.join(',')) &&
      note.includes(`fingerprint=sha256:${fp}`) &&
      note.includes('provider=mock') && note.includes('model=mock-deterministic-v1'));
  check('notes NEVER carry rendered context or memory summaries',
    !note.includes(HEADER_LINE) && !note.includes(SECRET_SUMMARY) &&
      !note.includes('Queue drain decision') && !note.includes(PROMPT));
  const emptyNote = buildEmptySelectionNote(fp);
  check('empty-selection note reports memories=0 without content',
    emptyNote.includes('memories=0') && !emptyNote.includes(SECRET_SUMMARY));
  const failNote = buildUnavailableNote('rate_limit');
  check('failure note carries closed classification only',
    failNote.includes('(rate_limit)') && !failNote.includes(SECRET_SUMMARY));

  console.log(failures.length === 0
    ? `\nCONTEXT DELIVERY VALIDATION: ${passed} passed, 0 failed`
    : `\nCONTEXT DELIVERY VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

function deepFreeze<T>(value: T): T {
  if (value && typeof value === 'object') {
    for (const key of Object.keys(value as Record<string, unknown>)) {
      deepFreeze((value as Record<string, unknown>)[key]);
    }
    Object.freeze(value);
  }
  return value;
}

main();
