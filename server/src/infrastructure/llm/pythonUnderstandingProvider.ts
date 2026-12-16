import { randomUUID } from 'node:crypto';

import type {
  CuratedSession,
  SessionUnderstandingPort,
  TopicProposal,
} from '../../application/ports';
import { LLMProviderError } from '../../application/errors';
import { httpUrlEnv, positiveIntegerEnv, requiredStringEnv } from './config';

export const PYTHON_UNDERSTANDING_PROVIDER = 'python';

export interface PythonUnderstandingConfig {
  baseUrl: string;
  internalToken: string;
  timeoutMs: number;
}

export function pythonUnderstandingConfigFromEnv(
  env: NodeJS.ProcessEnv = process.env,
): PythonUnderstandingConfig {
  return {
    baseUrl: httpUrlEnv(env, 'AI_BASE_URL', 'http://127.0.0.1:4320'),
    internalToken: requiredStringEnv(env, 'AI_INTERNAL_TOKEN', ''),
    timeoutMs: positiveIntegerEnv(env, 'AI_TIMEOUT_MS', 30_000),
  };
}

const MAX_RESPONSE_CHARS = 2_000_000;

type RawTopic = Record<string, unknown>;

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((entry) => typeof entry === 'string');
}

function asTopicProposal(raw: unknown): TopicProposal {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    throw new LLMProviderError('malformed_response', 'Python topic is not an object', PYTHON_UNDERSTANDING_PROVIDER);
  }
  const topic = raw as RawTopic;
  const title = topic.title;
  const summary = topic.summary;
  const knowledge = topic.knowledge;
  const supportingRecordIds = topic.supportingRecordIds;
  if (typeof title !== 'string' || title.trim().length === 0 || title.length > 300) {
    throw new LLMProviderError('malformed_response', 'Python topic has an invalid title', PYTHON_UNDERSTANDING_PROVIDER);
  }
  if (typeof summary !== 'string' || summary.trim().length === 0 || summary.length > 4000) {
    throw new LLMProviderError('malformed_response', 'Python topic has an invalid summary', PYTHON_UNDERSTANDING_PROVIDER);
  }
  if (typeof knowledge !== 'object' || knowledge === null || Array.isArray(knowledge)) {
    throw new LLMProviderError('malformed_response', 'Python topic is missing structured knowledge', PYTHON_UNDERSTANDING_PROVIDER);
  }
  if (!isStringArray(supportingRecordIds) || supportingRecordIds.length === 0 || supportingRecordIds.length > 100) {
    throw new LLMProviderError('malformed_response', 'Python topic has invalid supporting records', PYTHON_UNDERSTANDING_PROVIDER);
  }
  const confidence = topic.confidence;
  if (confidence !== undefined && (typeof confidence !== 'number' || !Number.isFinite(confidence) || confidence < 0 || confidence > 1)) {
    throw new LLMProviderError('malformed_response', 'Python topic has invalid confidence', PYTHON_UNDERSTANDING_PROVIDER);
  }
  const allowedKeys = new Set([
    'title', 'summary', 'whyDiscussed', 'whyNeeded', 'whyImportant', 'knowledge',
    'supportingRecordIds', 'confidence',
  ]);
  const unknown = Object.keys(topic).find((key) => !allowedKeys.has(key));
  if (unknown !== undefined) {
    throw new LLMProviderError('malformed_response', `Python topic contains unsupported field "${unknown}"`, PYTHON_UNDERSTANDING_PROVIDER);
  }
  const proposal: TopicProposal = {
    title: title.trim(),
    summary: summary.trim(),
    knowledge,
    supportingRecordIds,
  };
  if (typeof topic.whyDiscussed === 'string') proposal.whyDiscussed = topic.whyDiscussed;
  if (typeof topic.whyNeeded === 'string') proposal.whyNeeded = topic.whyNeeded;
  if (typeof topic.whyImportant === 'string') proposal.whyImportant = topic.whyImportant;
  if (typeof confidence === 'number') proposal.confidence = confidence;
  return proposal;
}

export class PythonUnderstandingProvider implements SessionUnderstandingPort {
  readonly identity = { provider: PYTHON_UNDERSTANDING_PROVIDER };

  constructor(private readonly config: PythonUnderstandingConfig) {}

  async understandSession(
    session: CuratedSession,
    options: { promptVersion: string },
  ): Promise<{ topics: TopicProposal[]; meta: { provider: string; model?: string; promptVersion: string; durationMs: number } }> {
    const startedAt = Date.now();
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), this.config.timeoutMs);

    const body = {
      requestId: randomUUID(),
      session: {
        sessionId: session.sessionId,
        title: session.title,
        startedAt: session.startedAt,
        ...(session.projectId === undefined
          ? {}
          : { projectId: session.projectId }),
      },
      records: session.records.map((record) => ({
        recordId: record.id,
        sequence: record.sequence,
        author: record.author,
        content: record.content,
        occurredAt: record.occurredAt,
      })),
    };

    let response: Response;
    try {
      response = await fetch(`${this.config.baseUrl}/v1/session-understanding/proposals`, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          authorization: `Bearer ${this.config.internalToken}`,
        },
        body: JSON.stringify(body),
        signal: controller.signal,
      });
    } catch (error) {
      clearTimeout(timer);
      if (error instanceof Error && error.name === 'AbortError') {
        throw new LLMProviderError('timeout', `Python understanding exceeded ${this.config.timeoutMs}ms`, this.identity.provider);
      }
      throw new LLMProviderError('unavailable', 'Python understanding could not be reached', this.identity.provider);
    }
    clearTimeout(timer);

    const responseText = await response.text();
    if (responseText.length > MAX_RESPONSE_CHARS) {
      throw new LLMProviderError('malformed_response', 'Python response exceeded the size limit', this.identity.provider);
    }

    if (!response.ok) {
      if (response.status === 413 || response.status === 422) {
        throw new LLMProviderError('malformed_response', `Python understanding rejected the request (${response.status})`, this.identity.provider);
      }
      if (response.status === 503) {
        throw new LLMProviderError('unavailable', 'Python understanding is unavailable', this.identity.provider);
      }
      if (response.status === 504) {
        throw new LLMProviderError('timeout', 'Python understanding timed out', this.identity.provider);
      }
      if (response.status === 429) {
        throw new LLMProviderError('rate_limit', 'Python understanding rate limited the request', this.identity.provider);
      }
      throw new LLMProviderError('unavailable', `Python understanding failed with status ${response.status}`, this.identity.provider);
    }

    let parsed: unknown;
    try {
      parsed = JSON.parse(responseText);
    } catch {
      throw new LLMProviderError('malformed_response', 'Python understanding returned invalid JSON', this.identity.provider);
    }
    if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
      throw new LLMProviderError('malformed_response', 'Python understanding response must be an object', this.identity.provider);
    }
    const payload = parsed as Record<string, unknown>;
    const topicsRaw = payload.topics;
    if (!Array.isArray(topicsRaw) || topicsRaw.length > 50) {
      throw new LLMProviderError('malformed_response', 'Python understanding returned an invalid topics array', this.identity.provider);
    }
    const topics = topicsRaw.map(asTopicProposal);

    const metaRaw = payload.meta;
    const metaRecord = typeof metaRaw === 'object' && metaRaw !== null && !Array.isArray(metaRaw)
      ? (metaRaw as Record<string, unknown>)
      : {};
    const model = typeof metaRecord.model === 'string' ? metaRecord.model : undefined;
    const promptVersion = typeof metaRecord.promptVersion === 'string'
      ? metaRecord.promptVersion
      : options.promptVersion;
    const durationMs = typeof metaRecord.durationMs === 'number' && Number.isFinite(metaRecord.durationMs)
      ? metaRecord.durationMs
      : Date.now() - startedAt;

    return {
      topics,
      meta: {
        provider: typeof metaRecord.provider === 'string' ? metaRecord.provider : this.identity.provider,
        ...(model !== undefined ? { model } : {}),
        promptVersion,
        durationMs,
      },
    };
  }
}