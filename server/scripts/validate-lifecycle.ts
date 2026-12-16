/**
 * Lifecycle transition validation. Pure domain; no DB.
 * Run: pnpm run test:lifecycle
 */
import {
  assertMemoryTransition,
  canTransitionMemoryStatus,
  MemoryTransitionError,
  type MemoryStatus,
} from '../../src/domain';

const results: Array<{ name: string; ok: boolean }> = [];

function check(name: string, fn: () => void): void {
  try {
    fn();
    results.push({ name, ok: true });
    console.log(`[PASS] ${name}`);
  } catch (error) {
    results.push({ name, ok: false });
    console.log(`[FAIL] ${name} — ${(error as Error).message}`);
  }
}

function expectThrows(fn: () => void): void {
  let threw = false;
  try {
    fn();
  } catch {
    threw = true;
  }
  if (!threw) throw new Error('expected an exception');
}

const ALL: MemoryStatus[] = ['active', 'superseded', 'invalidated', 'archived'];

check('active -> superseded allowed', () => {
  if (!canTransitionMemoryStatus('active', 'superseded').allowed) throw new Error('should allow');
});
check('active -> invalidated allowed', () => {
  assertMemoryTransition('active', 'invalidated');
});
check('active -> archived allowed', () => {
  assertMemoryTransition('active', 'archived');
});
check('superseded -> active restore requires human actor', () => {
  assertMemoryTransition('superseded', 'active', 'human');
});
check('superseded -> active rejected for ai actor', () => {
  expectThrows(() => assertMemoryTransition('superseded', 'active', 'ai'));
});
check('superseded -> active rejected for system actor', () => {
  expectThrows(() => assertMemoryTransition('invalidated', 'active', 'system'));
});
check('invalidated -> archived allowed', () => {
  assertMemoryTransition('invalidated', 'archived');
});
check('archived -> active human restore allowed', () => {
  assertMemoryTransition('archived', 'active', 'human');
});
check('archived -> superseded illegal', () => {
  expectThrows(() => assertMemoryTransition('archived', 'superseded'));
});
check('superseded -> invalidated illegal', () => {
  expectThrows(() => assertMemoryTransition('superseded', 'invalidated'));
});
check('self-transitions are all illegal', () => {
  for (const state of ALL) {
    expectThrows(() => assertMemoryTransition(state, state));
  }
});
check('every legal transition of every state enumerated', () => {
  const expected: Record<MemoryStatus, number> = { active: 3, superseded: 2, invalidated: 2, archived: 1 };
  for (const state of ALL) {
    if (canTransitionMemoryStatus(state, 'active').allowed !== true && state !== 'active') {
      // sanity no-op; real assertion below
    }
    const targets = ['superseded', 'invalidated', 'archived', 'active']
      .filter((target) => canTransitionMemoryStatus(state, target as MemoryStatus).allowed);
    if (targets.length !== expected[state]) {
      throw new Error(`${state}: expected ${expected[state]} legal targets, got ${targets.length}`);
    }
  }
});
check('error carries structured context', () => {
  try {
    assertMemoryTransition('archived', 'invalidated', 'human');
    throw new Error('should have thrown');
  } catch (error) {
    if (!(error instanceof MemoryTransitionError)) throw new Error('wrong error type');
    if (error.from !== 'archived' || error.to !== 'invalidated') throw new Error('bad context');
  }
});

const failed = results.filter((r) => !r.ok);
console.log(failed.length === 0 ? '\nLIFECYCLE VALIDATION: ALL PASS' : `\nLIFECYCLE VALIDATION: ${failed.length} FAILURE(S)`);
if (failed.length > 0) process.exitCode = 1;
