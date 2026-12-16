/**
 * Live reuse comparison against one saved Memory using the configured real
 * OpenCode CLI model. This is an integration check, not a mock-provider test.
 * Run: pnpm run test:real-rbac-reuse -- --memory-id <saved-memory-uuid>
 */
import { getConfig } from '../src/infrastructure/database/connection';
import { createPostgresStore } from '../src/infrastructure/database/repositories';
import { ApplicabilityService } from '../src/application/services/applicabilityService';
import { selectApplicabilityProvider } from '../src/infrastructure/llm/selectApplicabilityProvider';

const memoryIdArg = process.argv.indexOf('--memory-id');
const memoryId = memoryIdArg >= 0 ? process.argv[memoryIdArg + 1] : undefined;
const requirement = [
  'I am adding role-based access control for employees, managers, and administrators.',
  'Find the saved RBAC design and compare what matches, what differs, and what is reusable.',
  'Do not assume the roles or permission rules are identical; explain differences before adapting.',
].join(' ');

async function main(): Promise<void> {
  if (!memoryId) throw new Error('Pass a saved memory UUID with --memory-id.');
  getConfig();
  const store = createPostgresStore();
  const memory = await store.memories.getById(memoryId);
  if (!memory) throw new Error(`Saved memory ${memoryId} was not found.`);
  if (memory.status !== 'active' || memory.corpus !== 'canonical') {
    throw new Error('The live check only analyzes active canonical memories.');
  }

  const evaluator = new ApplicabilityService(selectApplicabilityProvider());
  const result = await evaluator.evaluate(requirement, [memory]);
  const evaluation = result.evaluations.find((candidate) => candidate.memoryId === memoryId);
  if (!evaluation) {
    throw new Error(`Real provider returned no accepted evaluation (${result.rejected.length} proposal(s) rejected).`);
  }
  if (result.meta.provider === 'mock') throw new Error('Mock applicability provider was selected.');

  console.log(`Provider: ${result.meta.provider}`);
  console.log(`Saved memory: ${memory.title}`);
  console.log(`Project ID: ${memory.projectId ?? 'not linked to a project'}`);
  console.log(`Applicability: ${evaluation.status}`);
  console.log(`Matches: ${evaluation.matches.join(' | ') || '(none returned)'}`);
  console.log(`Differences: ${evaluation.differences.join(' | ') || '(none returned)'}`);
  console.log(`Reusable knowledge: ${evaluation.reusableKnowledge.join(' | ') || '(none returned)'}`);
  console.log('LIVE OPENCODE RBAC REUSE CHECK: PASS');
}

main().catch((error: Error) => {
  console.error(`LIVE OPENCODE RBAC REUSE CHECK: FAIL — ${error.message}`);
  process.exitCode = 1;
});
