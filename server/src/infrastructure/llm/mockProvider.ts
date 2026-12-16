/**
 * Deterministic extraction provider for offline development and tests.
 *
 * An infrastructure adapter implementing LLMExtractionPort without
 * credentials or network. The OpenAI-compatible adapter is the real provider.
 *
 * Failure/behavior scenarios are selectable for tests via `mode`:
 *  - normal:      derives plausible proposals from record content markers
 *  - empty:       returns zero proposals
 *  - malformed:   returns structurally invalid payloads (schema stage must reject)
 *  - hallucinate: cites record ids that do not exist in the session (provenance stage)
 *  - provider_error / timeout / rate_limit: throw the corresponding failure
 */
import type {
  ExtractionRequestContext,
  ExtractionResult,
  LLMExtractionPort,
} from '../../application/ports';
import { LLMProviderError } from '../../application/errors';

export type MockProviderMode =
  | 'normal'
  | 'empty'
  | 'malformed'
  | 'hallucinate'
  | 'provider_error'
  | 'timeout'
  | 'rate_limit';

export function mockModeFromEnv(env: NodeJS.ProcessEnv = process.env): MockProviderMode {
  const raw = env.MOCK_LLM_MODE;
  return (['normal', 'empty', 'malformed', 'hallucinate', 'provider_error', 'timeout', 'rate_limit'] as const)
    .find((mode) => mode === raw) ?? 'normal';
}

export class MockExtractionProvider implements LLMExtractionPort {
  readonly provider = 'mock';

  constructor(private readonly mode: MockProviderMode = 'normal') {}

  async extractMemories(ctx: ExtractionRequestContext): Promise<ExtractionResult> {
    switch (this.mode) {
      case 'provider_error':
        throw new LLMProviderError('unavailable', 'mock provider unavailable', this.provider);
      case 'timeout':
        throw new LLMProviderError('timeout', 'mock provider timed out', this.provider);
      case 'rate_limit':
        throw new LLMProviderError('rate_limit', 'mock provider rate limited', this.provider);
      default:
        break;
    }

    if (this.mode === 'empty' || ctx.records.length === 0) {
      return this.done(ctx, []);
    }

    const first = ctx.records[0];
    const supporting = ctx.records.map((r) => r.id);

    if (this.mode === 'malformed') {
      // Structurally invalid payloads: unknown type + missing provenance +
      // non-array tags. All must be rejected at the schema stage.
      return this.done(ctx, [
        { type: 'conversation', title: '', content: 'x', summary: '', confidence: 'high' },
        { type: 'decision', title: 'No provenance', content: 'c', summary: 's', confidence: 0.5, sourceRecordIds: [] },
      ]);
    }

    if (this.mode === 'hallucinate') {
      // Plausible content, fabricated evidence ids: must be rejected by
      // provenance verification against stored records.
      return this.done(ctx, [
        {
          type: 'decision',
          title: 'Fabricated decision',
          content: 'This cites evidence that does not exist.',
          summary: 'Hallucinated provenance.',
          importance: 'critical',
          confidence: 0.99,
          tags: ['fabricated'],
          sourceRecordIds: ['00000000-0000-7000-8000-000000000000'],
        },
      ]);
    }

    // Normal: derive one problem and one decision when content suggests them;
    // otherwise a single technical_knowledge note. Confidence deliberately
    // exceeds the AI ceiling to prove application-side clamping.
    const proposals: Array<Record<string, unknown>> = [
      {
        type: 'problem',
        title: `Issue raised in "${ctx.session.title}"`,
        content: first.content.slice(0, 240),
        summary: `Problem captured during ${ctx.session.title}.`,
        importance: 'high',
        confidence: 0.99,
        tags: ['extracted'],
        sourceRecordIds: [first.id],
      },
    ];
    if (ctx.records.length > 1) {
      proposals.push({
        type: 'decision',
        title: `Direction agreed in "${ctx.session.title}"`,
        content: ctx.records[ctx.records.length - 1].content.slice(0, 240),
        summary: 'Decision distilled from the session discussion.',
        importance: 'medium',
        confidence: 0.8,
        tags: ['Extracted ', 'extracted'],
        sourceRecordIds: supporting,
      });
    }
    return this.done(ctx, proposals);
  }

  private done(ctx: ExtractionRequestContext, proposals: Array<Record<string, unknown>>): ExtractionResult {
    return {
      proposals,
      meta: {
        provider: this.provider,
        model: 'mock-deterministic-v1',
        promptVersion: ctx.instructionVersion,
        durationMs: 1,
      },
    };
  }
}
