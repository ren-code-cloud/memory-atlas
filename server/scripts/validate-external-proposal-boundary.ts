/**
 * Offline regression for the repaired external-proposal request boundary
 * (parseExternalProposal / parsePresentedExternalProposal).
 *
 * Pure in-memory: no database, no network, no container access. It loads the
 * shared differential battery fixture for its canonical valid body (b01) and
 * proves integer values survive the rebuild, the context-range guard fires,
 * error messages and validation ordering are preserved, and the presented
 * version validation is intact.
 */
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { parseExternalProposal, parsePresentedExternalProposal } from '../src/api/requestValidation';
import { ValidationError } from '../src/application/errors';

type Battery = { rows: { id: string; body: string }[] };

const failures: string[] = [];
let passed = 0;
function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (ok) passed += 1;
  else failures.push(label);
}

function expectError(value: unknown, parse: (v: unknown) => unknown, expectedMessage: string, label: string): void {
  try {
    parse(value);
    check(label, false, 'expected a ValidationError but parsing succeeded');
  } catch (error) {
    const message = error instanceof ValidationError ? error.message : String(error);
    check(label, error instanceof ValidationError && message === expectedMessage, `actual=${message}`);
  }
}

function withContext(base: Record<string, unknown>, patch: Record<string, unknown> | 'deleteSeqFirst'): Record<string, unknown> {
  const context: Record<string, unknown> = { ...(base.proposalContext as Record<string, unknown>) };
  if (patch === 'deleteSeqFirst') delete context.seqFirst;
  else Object.assign(context, patch);
  return { ...base, proposalContext: context };
}

function main(): void {
  const batteryPath = resolve(process.cwd(), 'contracts/fixtures/external-proposal-transport.battery.json');
  const battery = JSON.parse(readFileSync(batteryPath, 'utf8')) as Battery;
  const b01Row = battery.rows.find((row) => row.id === 'b01-register-happy');
  if (!b01Row) {
    console.log('[FAIL] battery fixture row b01-register-happy not found');
    process.exit(1);
  }
  const b01 = JSON.parse(b01Row.body) as Record<string, unknown>;

  {
    const parsed = parseExternalProposal(b01);
    const ctx = parsed.proposalContext as Record<string, unknown>;
    check('register: valid context retains exact seqFirst (number 3)',
      ctx.seqFirst === 3 && typeof ctx.seqFirst === 'number',
      `actual=${String(ctx.seqFirst)} typeof=${typeof ctx.seqFirst}`);
    check('register: valid context retains exact seqLastExclusive (number 7)',
      ctx.seqLastExclusive === 7 && typeof ctx.seqLastExclusive === 'number',
      `actual=${String(ctx.seqLastExclusive)} typeof=${typeof ctx.seqLastExclusive}`);
    check('register: valid context retains exact assessmentVersion (number 1)',
      ctx.assessmentVersion === 1 && typeof ctx.assessmentVersion === 'number',
      `actual=${String(ctx.assessmentVersion)} typeof=${typeof ctx.assessmentVersion}`);
    check('register: valid parse keeps fingerprints and no supersedesCandidateId key',
      ctx.taskFingerprint === '014a2dd47d5ca1559cf6495d3b9c63fe25db2418b36a0299f309a5e0ad05e1d1' &&
      ctx.assessmentFingerprint === 'fd00900d8e13db6c742729bfd3ad2abb316d58754d04dcc9e0b7af1825824caa' &&
      !('supersedesCandidateId' in ctx),
      `actual keys=${JSON.stringify(Object.keys(ctx).sort())}`);
    check('register: valid parse preserves externalRef and candidateId',
      parsed.externalRef === 'opencode://session/ses_demo123/task/3-7' &&
      parsed.candidateId === '6e236461697f7d7bd26c6d0b0c4a8f86695d7e2dc12f6f5f4d1d9d2617cc38a2');
  }

  for (const [field, expectedMessage, badValue] of [
    ['seqFirst', 'proposalContext.seqFirst must be an integer between 0 and 2147483647', -1],
    ['seqFirst', 'proposalContext.seqFirst must be an integer between 0 and 2147483647', 2_147_483_648],
    ['seqLastExclusive', 'proposalContext.seqLastExclusive must be an integer between 1 and 2147483647', 0],
    ['seqLastExclusive', 'proposalContext.seqLastExclusive must be an integer between 1 and 2147483647', 2_147_483_648],
    ['assessmentVersion', 'proposalContext.assessmentVersion must be an integer between 1 and 2147483647', 0],
    ['assessmentVersion', 'proposalContext.assessmentVersion must be an integer between 1 and 2147483647', 2_147_483_648],
  ] as const) {
    expectError(withContext(b01, { [field]: badValue }), parseExternalProposal, expectedMessage,
      `register: ${field} out-of-range (${badValue}) keeps the integer-range message`);
  }
  expectError(withContext(b01, { seqFirst: 3.5 }), parseExternalProposal,
    'proposalContext.seqFirst must be an integer between 0 and 2147483647',
    'register: seqFirst non-integer (3.5) keeps the integer-range message');
  expectError(withContext(b01, { seqFirst: '3' }), parseExternalProposal,
    'proposalContext.seqFirst must be an integer between 0 and 2147483647',
    'register: seqFirst string ("3") keeps the integer-range message');
  expectError(withContext(b01, 'deleteSeqFirst'), parseExternalProposal,
    'proposalContext.seqFirst must be an integer between 0 and 2147483647',
    'register: seqFirst missing keeps the integer-range message');

  const rangeErr = 'proposalContext contains an invalid fingerprint or task range';
  expectError(withContext(b01, { seqFirst: 7 }), parseExternalProposal, rangeErr,
    'register: seqLastExclusive == seqFirst is rejected by the context-range guard');
  expectError({ ...withContext(b01, { seqFirst: 8 }), externalRef: 'opencode://session/ses_x/task/1-2' },
    parseExternalProposal, rangeErr,
    'register: seqLastExclusive < seqFirst is rejected by the context-range guard (valid integers)');
  expectError(withContext(b01, { supersedesCandidateId: 'zzz' }), parseExternalProposal, rangeErr,
    'register: malformed supersedesCandidateId still reports the fingerprint guard');
  expectError({ ...withContext(b01, { seqFirst: 8 }), externalRef: '' },
    parseExternalProposal, rangeErr,
    'register: ordering unchanged — context-range guard reported before body-level externalRef');

  {
    const parsed = parsePresentedExternalProposal({
      externalRef: 'opencode://session/ses_demo123/task/3-7',
      proposalVersion: 1,
    });
    check('presented: valid body returns exact values',
      parsed.externalRef === 'opencode://session/ses_demo123/task/3-7' && parsed.proposalVersion === 1,
      `actual=${JSON.stringify(parsed)}`);
  }
  const presentedVersionErr = 'proposalVersion must be an integer between 1 and 2147483647';
  for (const [label, value] of [
    ['missing (undefined)', undefined],
    ['zero', 0],
    ['negative', -1],
    ['non-integer 1.5', 1.5],
    ['string "1"', '1'],
    ['over int32', 2_147_483_648],
  ] as const) {
    expectError({ externalRef: 'opencode://session/ses_demo123/task/3-7', proposalVersion: value },
      parsePresentedExternalProposal, presentedVersionErr, `presented: proposalVersion ${label} keeps the integer-range message`);
  }
  expectError({ externalRef: '', proposalVersion: 0 }, parsePresentedExternalProposal,
    'externalRef must be a non-empty string of at most 2000 characters',
    'presented: validation order unchanged (externalRef reported before proposalVersion)');

  if (failures.length > 0) {
    console.log(`EXTERNAL-PROPOSAL-BOUNDARY: ${passed} passed, ${failures.length} failed`);
    failures.forEach((failure) => console.log(`  - ${failure}`));
    process.exit(1);
  }
  console.log(`EXTERNAL-PROPOSAL-BOUNDARY: all ${passed} checks passed`);
}

main();
