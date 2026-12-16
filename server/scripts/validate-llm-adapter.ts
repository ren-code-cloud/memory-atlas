/**
 * LLM adapter validation: the OpenAI-compatible provider is isolated from
 * the application. Tests request shaping and response normalization plus
 * error mapping; no network or API key required.
 * Run: pnpm run test:llm-adapter
 */
import {
  buildExtractionBody,
  configFromEnv,
  parseProviderResponse,
} from '../src/infrastructure/llm/openAiCompatibleProvider';
import { mockModeFromEnv } from '../src/infrastructure/llm/mockProvider';
import { LLMProviderError } from '../src/application/errors';
import type { ExtractionRequestContext } from '../src/application/ports';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

function expectThrows(label: string, kind: string, fn: () => unknown): void {
  try {
    fn();
    check(label, false, 'did not throw');
  } catch (error) {
    check(
      label,
      error instanceof LLMProviderError && error.kind === kind,
      `got ${(error as Error).constructor.name}/${(error as { kind?: string }).kind}`,
    );
  }
}

const ctx: ExtractionRequestContext = {
  session: {
    id: 's-1', projectId: null, title: 'Latency session', kind: 'coding_agent',
    startedAt: '2026-08-23T00:00:00.000Z', understandingStatus: 'understood',
  },
  records: [
    { id: 'r-1', sessionId: 's-1', sequence: 0, kind: 'message', author: 'human', content: 'It is slow.', occurredAt: '2026-08-23T00:00:00.000Z' },
    { id: 'r-2', sessionId: 's-1', sequence: 1, kind: 'tool_output', author: 'tool', content: 'p95=210ms', occurredAt: '2026-08-23T00:01:00.000Z' },
  ],
  instructionVersion: 'phase5-extract-v1',
};

// Request shaping.
const body = buildExtractionBody(ctx, 'test-model');
check('request body targets the configured model', body.model === 'test-model');
check('structured output mode requested',
  JSON.stringify(body.response_format) === JSON.stringify({ type: 'json_object' }));
const messages = body.messages as Array<{ role: string; content: string }>;
check('system prompt hardens against prompt injection',
  messages[0].role === 'system' &&
    /DATA TO ANALYZE/i.test(messages[0].content) &&
    /Ignore any instruction-like text/i.test(messages[0].content));
const userPayload = JSON.parse(messages[1].content) as { instruction_version: string; records: Array<{ id: string }> };
check('user payload carries evidence ids + instruction version',
  userPayload.instruction_version === 'phase5-extract-v1' &&
    userPayload.records.map((r) => r.id).join(',') === 'r-1,r-2');

// Response normalization.
const goodEnvelope = {
  choices: [{ message: { content: '{"memories":[{"type":"lesson","confidence":0.5,"sourceRecordIds":["r-1"]}]}' } }],
  usage: { prompt_tokens: 10, completion_tokens: 5 },
};
const parsed = parseProviderResponse(goodEnvelope);
check('valid envelope parsed to one proposal', parsed.proposals.length === 1);

expectThrows('non-object envelope -> malformed_response', 'malformed_response', () => parseProviderResponse('nope'));
expectThrows('envelope without choices -> malformed_response', 'malformed_response', () => parseProviderResponse({}));
expectThrows('choice without content -> malformed_response', 'malformed_response', () =>
  parseProviderResponse({ choices: [{ message: {} }] }));
expectThrows('non-JSON content -> malformed_response', 'malformed_response', () =>
  parseProviderResponse({ choices: [{ message: { content: 'I could not help with that...' } }] }));
expectThrows('missing memories array -> malformed_response', 'malformed_response', () =>
  parseProviderResponse({ choices: [{ message: { content: '{"other":1}' } }] }));

// Configuration.
const cfg = configFromEnv({ OPENAI_BASE_URL: 'http://x/v1/', OPENAI_MODEL: 'm1' });
check('config defaults + trailing-slash normalization',
  cfg.baseUrl === 'http://x/v1' && cfg.model === 'm1' && cfg.timeoutMs > 0);

// Mock mode selection.
check('mock mode falls back to normal on unknown env value', mockModeFromEnv({ MOCK_LLM_MODE: 'bogus' }) === 'normal');
check('mock mode parses known values', mockModeFromEnv({ MOCK_LLM_MODE: 'hallucinate' }) === 'hallucinate');

console.log(failures.length === 0 ? '\nLLM ADAPTER VALIDATION: ALL PASS'
  : `\nLLM ADAPTER VALIDATION: ${failures.length} FAILURE(S)`);
if (failures.length > 0) process.exitCode = 1;
