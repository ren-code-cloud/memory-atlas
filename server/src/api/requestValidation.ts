import {
  IMPORTANCE_LEVELS,
  MEMORY_CORPUS_TYPES,
  MEMORY_ORIGINS,
  MEMORY_SCOPES,
  MEMORY_STATUSES,
  MEMORY_TYPES,
  PROJECT_STATUSES,
  RAW_RECORD_KINDS,
  RECORD_AUTHORS,
  RELATIONSHIP_ORIGINS,
  RELATIONSHIP_TYPES,
  SESSION_KINDS,
  UNDERSTANDING_STATUSES,
  type Feature,
  type Memory,
  type MemoryRelationship,
  type Project,
  type RawRecord,
  type Session,
} from '../../../src/domain';
import type { LifecycleActor } from '../../../src/domain';
import type { ContextRequest, KnowledgeGraphOptions } from '../application/ports';
import type { MemorySearchRequest } from '../application/services/memoryRetrievalService';
import { MalformedIdentifierError, ValidationError } from '../application/errors';

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const MAX_TITLE = 500;
const MAX_CONTENT = 100_000;
const MAX_SUMMARY = 10_000;
const MAX_NOTE = 500;
const MAX_DESCRIPTION = 2_000;
const MAX_TAG = 200;
const MAX_ID = 128;

export function parseProject(value: unknown): Project {
  const body = objectValue(value, 'project');
  allowedKeys(body, ['id', 'name', 'description', 'status', 'createdAt', 'updatedAt'], 'project');
  return {
    id: uuid(body.id, 'project.id'),
    name: requiredString(body.name, 'project.name', 200),
    ...(body.description === undefined ? {} : { description: optionalString(body.description, 'project.description', MAX_DESCRIPTION) }),
    status: enumValue(body.status, PROJECT_STATUSES, 'project.status'),
    createdAt: isoDate(body.createdAt, 'project.createdAt'),
    updatedAt: isoDate(body.updatedAt, 'project.updatedAt'),
  };
}

export function parseFeature(value: unknown): Feature {
  const body = objectValue(value, 'feature');
  allowedKeys(body, ['id', 'projectId', 'name', 'description', 'status'], 'feature');
  return {
    id: uuid(body.id, 'feature.id'),
    projectId: uuid(body.projectId, 'feature.projectId'),
    name: requiredString(body.name, 'feature.name', 200),
    ...(body.description === undefined ? {} : { description: optionalString(body.description, 'feature.description', MAX_DESCRIPTION) }),
    status: enumValue(body.status, PROJECT_STATUSES, 'feature.status'),
  };
}

export function parseSessionIngestion(value: unknown): { session: Session; records: RawRecord[] } {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['session', 'records'], 'body');
  const recordsValue = body.records ?? [];
  if (!Array.isArray(recordsValue) || recordsValue.length > 10_000) {
    throw new ValidationError('records must be an array with at most 10000 entries');
  }
  return {
    session: parseSession(body.session),
    records: recordsValue.map((record) => parseRawRecord(record)),
  };
}

export function parseSession(value: unknown): Session {
  const body = objectValue(value, 'session');
  allowedKeys(body, ['id', 'projectId', 'title', 'kind', 'startedAt', 'endedAt', 'understandingStatus', 'summary', 'originTool'], 'session');
  return {
    id: uuid(body.id, 'session.id'),
    projectId: nullableUuid(body.projectId, 'session.projectId'),
    title: requiredString(body.title, 'session.title', MAX_TITLE),
    kind: enumValue(body.kind, SESSION_KINDS, 'session.kind'),
    startedAt: isoDate(body.startedAt, 'session.startedAt'),
    ...(body.endedAt === undefined ? {} : { endedAt: isoDate(body.endedAt, 'session.endedAt') }),
    understandingStatus: enumValue(body.understandingStatus, UNDERSTANDING_STATUSES, 'session.understandingStatus'),
    ...(body.summary === undefined ? {} : { summary: optionalString(body.summary, 'session.summary', MAX_SUMMARY) }),
    ...(body.originTool === undefined ? {} : { originTool: optionalString(body.originTool, 'session.originTool', MAX_TAG) }),
  };
}

export function parseRawRecord(value: unknown): RawRecord {
  const body = objectValue(value, 'record');
  allowedKeys(body, ['id', 'sessionId', 'sequence', 'kind', 'author', 'content', 'occurredAt'], 'record');
  if (typeof body.sequence !== 'number' || !Number.isInteger(body.sequence) || body.sequence < 0) {
    throw new ValidationError('record.sequence must be a non-negative integer');
  }
  return {
    id: uuid(body.id, 'record.id'),
    sessionId: uuid(body.sessionId, 'record.sessionId'),
    sequence: body.sequence,
    kind: enumValue(body.kind, RAW_RECORD_KINDS, 'record.kind'),
    author: enumValue(body.author, RECORD_AUTHORS, 'record.author'),
    content: requiredString(body.content, 'record.content', MAX_CONTENT),
    occurredAt: isoDate(body.occurredAt, 'record.occurredAt'),
  };
}

export function parseMemory(value: unknown): Memory {
  const body = objectValue(value, 'memory');
  allowedKeys(body, ['id', 'type', 'scope', 'projectId', 'featureIds', 'title', 'content', 'summary', 'importance', 'confidence', 'status', 'origin', 'corpus', 'sources', 'tags', 'createdAt', 'updatedAt', 'knowledgeEffectiveAt'], 'memory');
  if (typeof body.confidence !== 'number' || !Number.isFinite(body.confidence) || body.confidence < 0 || body.confidence > 1) {
    throw new ValidationError('memory.confidence must be a number between 0 and 1');
  }
  const featureIds = stringArray(body.featureIds, 'memory.featureIds', 100, MAX_ID);
  featureIds.forEach((id) => uuid(id, 'memory.featureIds[]'));
  const sources = arrayValue(body.sources, 'memory.sources', 100).map((source) => parseSource(source));
  const tags = stringArray(body.tags, 'memory.tags', 100, MAX_TAG);
  return {
    id: uuid(body.id, 'memory.id'),
    type: enumValue(body.type, MEMORY_TYPES, 'memory.type'),
    scope: enumValue(body.scope, MEMORY_SCOPES, 'memory.scope'),
    projectId: nullableUuid(body.projectId, 'memory.projectId'),
    featureIds,
    title: requiredString(body.title, 'memory.title', MAX_TITLE),
    content: requiredString(body.content, 'memory.content', MAX_CONTENT),
    summary: requiredString(body.summary, 'memory.summary', MAX_SUMMARY),
    importance: enumValue(body.importance, IMPORTANCE_LEVELS, 'memory.importance'),
    confidence: body.confidence,
    status: enumValue(body.status, MEMORY_STATUSES, 'memory.status'),
    origin: enumValue(body.origin ?? 'human', MEMORY_ORIGINS, 'memory.origin'),
    ...(body.corpus === undefined ? {} : { corpus: enumValue(body.corpus, MEMORY_CORPUS_TYPES, 'memory.corpus') }),
    sources,
    tags,
    createdAt: isoDate(body.createdAt, 'memory.createdAt'),
    updatedAt: isoDate(body.updatedAt, 'memory.updatedAt'),
    ...(body.knowledgeEffectiveAt === undefined ? {} : { knowledgeEffectiveAt: isoDate(body.knowledgeEffectiveAt, 'memory.knowledgeEffectiveAt') }),
  };
}

export function parseRelationship(value: unknown): MemoryRelationship {
  const body = objectValue(value, 'relationship');
  allowedKeys(body, ['id', 'type', 'sourceMemoryId', 'targetMemoryId', 'origin', 'confidence', 'createdAt', 'note'], 'relationship');
  if (typeof body.confidence !== 'number' || !Number.isFinite(body.confidence) || body.confidence < 0 || body.confidence > 1) {
    throw new ValidationError('relationship.confidence must be a number between 0 and 1');
  }
  return {
    id: uuid(body.id, 'relationship.id'),
    type: enumValue(body.type, RELATIONSHIP_TYPES, 'relationship.type'),
    sourceMemoryId: uuid(body.sourceMemoryId, 'relationship.sourceMemoryId'),
    targetMemoryId: uuid(body.targetMemoryId, 'relationship.targetMemoryId'),
    origin: enumValue(body.origin, RELATIONSHIP_ORIGINS, 'relationship.origin'),
    confidence: body.confidence,
    createdAt: isoDate(body.createdAt, 'relationship.createdAt'),
    ...(body.note === undefined ? {} : { note: optionalString(body.note, 'relationship.note', MAX_NOTE) }),
  };
}

export function parseLifecycle(value: unknown): { to: Memory['status']; actor: LifecycleActor } {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['to', 'actor'], 'body');
  if (body.actor !== 'human') {
    throw new ValidationError('actor must be human for lifecycle mutations');
  }
  return { to: enumValue(body.to, MEMORY_STATUSES, 'to'), actor: 'human' as const };
}

export function parseUnderstanding(value: unknown): { status: 'understood' | 'failed'; summary?: string } {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['status', 'summary'], 'body');
  const status = enumValue(body.status, ['understood', 'failed'] as const, 'status');
  return { status, ...(body.summary === undefined ? {} : { summary: optionalString(body.summary, 'summary', MAX_SUMMARY) }) };
}

/**
 * PHASE 16 STAGE 2C: task-slice bounds for range understanding. Both bounds
 * are required integers; ordering and finalized-length checks live in the
 * service (which owns the record count), but malformed shapes fail here.
 */
export function parseUnderstandRange(value: unknown): { seqFirst: number; seqLastExclusive: number } {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['seqFirst', 'seqLastExclusive'], 'body');
  integerInRange(body.seqFirst, 'seqFirst', 0, 10_000);
  integerInRange(body.seqLastExclusive, 'seqLastExclusive', 0, 10_000);
  const seqFirst = body.seqFirst as number;
  const seqLastExclusive = body.seqLastExclusive as number;
  if (seqFirst >= seqLastExclusive) {
    throw new ValidationError('seqFirst must be strictly less than seqLastExclusive');
  }
  return { seqFirst, seqLastExclusive };
}

/**
 * A temporary OpenCode topic slice for analysis. This shape deliberately has
 * no Atlas session id or record ids: the server creates short-lived evidence
 * identities and does not ingest these records into the session archive.
 */
export function parseTransientUnderstanding(value: unknown): {
  session: {
    projectId: string | null;
    title: string;
    kind: 'coding_agent';
    startedAt: string;
    originTool: string;
  };
  records: Array<Pick<RawRecord, 'sequence' | 'kind' | 'author' | 'content' | 'occurredAt'>>;
} {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['session', 'records'], 'body');
  const sessionBody = objectValue(body.session, 'session');
  allowedKeys(sessionBody, ['projectId', 'title', 'startedAt', 'originTool'], 'session');
  const projectId = sessionBody.projectId === undefined ? null : nullableUuid(sessionBody.projectId, 'session.projectId');
  const recordsValue = arrayValue(body.records, 'records', 200);
  if (recordsValue.length === 0) throw new ValidationError('records must contain at least one conversation record');
  const records = recordsValue.map((value, index) => {
    const record = objectValue(value, `records[${index}]`);
    allowedKeys(record, ['sequence', 'kind', 'author', 'content', 'occurredAt'], `records[${index}]`);
    integerInRange(record.sequence, `records[${index}].sequence`, 0, 10_000);
    const parsed = {
      sequence: record.sequence as number,
      kind: enumValue(record.kind, RAW_RECORD_KINDS, `records[${index}].kind`),
      author: enumValue(record.author, RECORD_AUTHORS, `records[${index}].author`),
      content: requiredString(record.content, `records[${index}].content`, MAX_CONTENT),
      occurredAt: isoDate(record.occurredAt, `records[${index}].occurredAt`),
    };
    return parsed;
  });
  if (records.some((record, index) => index > 0 && record.sequence <= records[index - 1].sequence)) {
    throw new ValidationError('records must be ordered by unique, increasing sequence numbers');
  }
  return {
    session: {
      projectId,
      title: requiredString(sessionBody.title, 'session.title', MAX_TITLE),
      kind: 'coding_agent',
      startedAt: isoDate(sessionBody.startedAt, 'session.startedAt'),
      originTool: optionalString(sessionBody.originTool ?? 'opencode', 'session.originTool', MAX_TAG),
    },
    records,
  };
}

export function parseDecision(value: unknown): {
  candidateId: string;
  decision: 'approved' | 'rejected' | 'deferred';
  actor: 'human';
  note?: string;
  proposal?: Memory;
  artifact?: {
    topicId: string;
    artifactId: string;
    sourceRecordIds: string[];
    sourceFingerprint: string;
    documentHash: string;
    artifactVersion: number;
  };
} {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['candidateId', 'decision', 'actor', 'note', 'proposal', 'artifact'], 'body');
  const candidateId = requiredString(body.candidateId, 'candidateId', 64);
  const decision = enumValue(body.decision, ['approved', 'rejected', 'deferred'] as const, 'decision');
  if (body.actor !== 'human') {
    throw new ValidationError('actor must be human for memory decisions');
  }
  return {
    candidateId,
    decision,
    actor: 'human' as const,
    ...(body.note === undefined ? {} : { note: optionalString(body.note, 'note', MAX_NOTE) }),
    ...(body.proposal === undefined ? {} : { proposal: parseMemory(body.proposal) }),
    ...(body.artifact === undefined ? {} : { artifact: parseArtifactReference(body.artifact) }),
  };
}

export function parseExternalDecision(value: unknown): {
  externalRef: string;
  decision: ReturnType<typeof parseDecision>;
  proposalVersion?: number;
} {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['externalRef', 'candidateId', 'decision', 'actor', 'note', 'proposal', 'proposalVersion'], 'body');
  const externalRef = requiredString(body.externalRef, 'externalRef', 2_000);
  const decisionBody = { ...body };
  delete decisionBody.externalRef;
  delete decisionBody.proposalVersion;
  const proposalVersion = body.proposalVersion === undefined
    ? undefined
    : integerInRange(body.proposalVersion, 'proposalVersion', 1, 2_147_483_647);
  return {
    externalRef,
    decision: parseDecision(decisionBody),
    ...(proposalVersion === undefined ? {} : { proposalVersion: body.proposalVersion as number }),
  };
}

export function parseExternalProposal(value: unknown): {
  externalRef: string;
  candidateId: string;
  proposal: Memory;
  proposalContext: Record<string, unknown>;
  artifact?: ReturnType<typeof parseArtifactReference>;
} {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['externalRef', 'candidateId', 'proposal', 'proposalContext', 'artifact'], 'body');
  const context = objectValue(body.proposalContext, 'proposalContext');
  allowedKeys(context, [
    'taskFingerprint', 'seqFirst', 'seqLastExclusive', 'assessmentFingerprint', 'assessmentVersion',
    'supersedesCandidateId',
  ], 'proposalContext');
  const parsedContext: Record<string, unknown> = {
    taskFingerprint: requiredString(context.taskFingerprint, 'proposalContext.taskFingerprint', 64),
    seqFirst: integerInRange(context.seqFirst, 'proposalContext.seqFirst', 0, 2_147_483_647),
    seqLastExclusive: integerInRange(context.seqLastExclusive, 'proposalContext.seqLastExclusive', 1, 2_147_483_647),
    assessmentFingerprint: requiredString(context.assessmentFingerprint, 'proposalContext.assessmentFingerprint', 128),
    assessmentVersion: integerInRange(context.assessmentVersion, 'proposalContext.assessmentVersion', 1, 2_147_483_647),
    ...(context.supersedesCandidateId === undefined ? {} : {
      supersedesCandidateId: requiredString(context.supersedesCandidateId, 'proposalContext.supersedesCandidateId', 64),
    }),
  };
  if (typeof parsedContext.taskFingerprint !== 'string' || !/^[a-f0-9]{64}$/i.test(parsedContext.taskFingerprint) ||
      (parsedContext.supersedesCandidateId !== undefined &&
        (typeof parsedContext.supersedesCandidateId !== 'string' || !/^[a-f0-9]{64}$/i.test(parsedContext.supersedesCandidateId))) ||
      (parsedContext.seqLastExclusive as number) <= (parsedContext.seqFirst as number)) {
    throw new ValidationError('proposalContext contains an invalid fingerprint or task range');
  }
  return {
    externalRef: requiredString(body.externalRef, 'externalRef', 2_000),
    candidateId: requiredString(body.candidateId, 'candidateId', 64),
    proposal: parseMemory(body.proposal),
    proposalContext: parsedContext,
    ...(body.artifact === undefined ? {} : { artifact: parseArtifactReference(body.artifact) }),
  };
}

export function parsePresentedExternalProposal(value: unknown): {
  externalRef: string;
  proposalVersion: number;
} {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['externalRef', 'proposalVersion'], 'body');
  return {
    externalRef: requiredString(body.externalRef, 'externalRef', 2_000),
    proposalVersion: integerInRange(body.proposalVersion, 'proposalVersion', 1, 2_147_483_647),
  };
}

export function parseExpireStaleBody(value: unknown): {
  externalRef?: string;
  limit?: number;
} {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['externalRef', 'limit'], 'body');
  return {
    ...(body.externalRef === undefined ? {} : {
      externalRef: requiredString(body.externalRef, 'externalRef', 2_000),
    }),
    ...(body.limit === undefined ? {} : {
      limit: integerInRange(body.limit, 'limit', 1, 10_000),
    }),
  };
}

function parseArtifactReference(value: unknown): {
  topicId: string;
  artifactId: string;
  sourceRecordIds: string[];
  sourceFingerprint: string;
  documentHash: string;
  artifactVersion: number;
} {
  const body = objectValue(value, 'artifact');
  allowedKeys(body, ['topicId', 'artifactId', 'sourceRecordIds', 'sourceFingerprint', 'documentHash', 'artifactVersion'], 'artifact');
  const sourceRecordIds = stringArray(body.sourceRecordIds, 'artifact.sourceRecordIds', 100, MAX_ID);
  if (sourceRecordIds.length === 0 || new Set(sourceRecordIds).size !== sourceRecordIds.length) {
    throw new ValidationError('artifact.sourceRecordIds must contain unique record ids');
  }
  integerInRange(body.artifactVersion, 'artifact.artifactVersion', 1, 100);
  const topicId = requiredString(body.topicId, 'artifact.topicId', 128);
  const artifactId = requiredString(body.artifactId, 'artifact.artifactId', 128);
  const sourceFingerprint = requiredString(body.sourceFingerprint, 'artifact.sourceFingerprint', 128);
  const documentHash = requiredString(body.documentHash, 'artifact.documentHash', 128);
  if (!/^[a-f0-9]{64}$/i.test(sourceFingerprint) || !/^[a-f0-9]{64}$/i.test(documentHash)) {
    throw new ValidationError('artifact hashes must be SHA-256 hex strings');
  }
  if (!/^[a-f0-9]{64}$/i.test(topicId)) {
    throw new ValidationError('artifact.topicId must be a SHA-256 hex string');
  }
  if (!/^[a-f0-9]{64}$/i.test(artifactId)) {
    throw new ValidationError('artifact.artifactId must be a SHA-256 hex string');
  }
  return {
    topicId,
    artifactId,
    sourceRecordIds,
    sourceFingerprint,
    documentHash,
    artifactVersion: body.artifactVersion as number,
  };
}

export function parseSearch(value: unknown): MemorySearchRequest {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['query', 'limit', 'statuses', 'projectId', 'scope', 'type', 'tag', 'corpus'], 'body');
  if (typeof body.query !== 'string') throw new ValidationError('query must be a string');
  if (body.query.trim().length === 0 || body.query.length > 512) throw new ValidationError('query must contain 1 to 512 characters');
  if (body.limit !== undefined) integerInRange(body.limit, 'limit', 1, 50);
  if (body.statuses !== undefined) {
    if (!Array.isArray(body.statuses) || body.statuses.length === 0 || body.statuses.length > 10) throw new ValidationError('statuses must be a non-empty array');
    body.statuses.forEach((status) => enumValue(status, MEMORY_STATUSES, 'statuses[]'));
  }
  if (body.projectId !== undefined && body.projectId !== null) uuid(body.projectId, 'projectId');
  if (body.scope !== undefined) enumValue(body.scope, MEMORY_SCOPES, 'scope');
  if (body.type !== undefined) enumValue(body.type, MEMORY_TYPES, 'type');
  if (body.tag !== undefined) requiredString(body.tag, 'tag', MAX_TAG);
  if (body.corpus !== undefined) enumValue(body.corpus, ['canonical', 'fixture', 'all'] as const, 'corpus');
  return {
    query: body.query,
    ...(body.limit !== undefined ? { limit: body.limit as number } : {}),
    ...(body.statuses !== undefined ? { statuses: body.statuses as Memory['status'][] } : {}),
    ...(body.projectId !== undefined ? { projectId: body.projectId as string | null } : {}),
    ...(body.scope !== undefined ? { scope: body.scope as Memory['scope'] } : {}),
    ...(body.type !== undefined ? { type: body.type as Memory['type'] } : {}),
    ...(body.tag !== undefined ? { tag: body.tag as string } : {}),
    ...(body.corpus !== undefined ? { corpus: body.corpus as 'canonical' | 'fixture' | 'all' } : {}),
  };
}

/**
 * PHASE 15 REMEDIATION (P0): safely coerces an Express HTTP query value into
 * an integer. Only a clean decimal string (or a genuine in-process integer)
 * is accepted; everything else — floats, negatives-as-text, empty strings,
 * arrays, objects — is rejected with the SAME validation message as a bad
 * in-process integer. Range enforcement is unchanged (the service hard limits
 * stay authoritative downstream as well).
 */
function coerceQueryInteger(value: unknown, name: string, min: number, max: number): number | undefined {
  if (value === undefined) return undefined;
  const text = typeof value === 'number' ? String(value) : typeof value === 'string' ? value.trim() : '';
  if (text === '' || !/^\d+$/.test(text)) {
    throw new ValidationError(`${name} must be an integer between ${min} and ${max}`);
  }
  const parsed = Number(text);
  if (!Number.isSafeInteger(parsed) || parsed < min || parsed > max) {
    throw new ValidationError(`${name} must be an integer between ${min} and ${max}`);
  }
  return parsed;
}

/**
 * PHASE 15 REMEDIATION (P0): safely coerces an Express HTTP query value into
 * a boolean. Only the exact strings "true"/"false" (or a genuine in-process
 * boolean) are accepted; "yes", "1", "0", and every other value are rejected
 * with the same validation error as before.
 */
function coerceQueryBoolean(value: unknown, name: string): boolean | undefined {
  if (value === undefined) return undefined;
  if (typeof value === 'boolean') return value;
  if (value === 'true') return true;
  if (value === 'false') return false;
  throw new ValidationError(`${name} must be a boolean`);
}

export function parseKnowledgeGraphQuery(query: unknown): KnowledgeGraphOptions {
  const body = objectValue(query ?? {}, 'query');
  allowedKeys(body, ['depth', 'maxNodes', 'maxEdges', 'maxPaths', 'corpus', 'includeSessions'], 'query');
  const options: KnowledgeGraphOptions = {};
  // PHASE 15 REMEDIATION (P0): Express delivers query parameters as strings
  // ("?depth=2" arrives as "2"). Coerce HTTP string values to integers FIRST,
  // then run the SAME integer/range validation as before — permissive JS
  // coercion is never trusted directly.
  const depth = coerceQueryInteger(body.depth, 'depth', 0, 3);
  if (depth !== undefined) options.maxDepth = depth;
  const maxNodes = coerceQueryInteger(body.maxNodes, 'maxNodes', 1, 200);
  if (maxNodes !== undefined) options.maxNodes = maxNodes;
  const maxEdges = coerceQueryInteger(body.maxEdges, 'maxEdges', 1, 400);
  if (maxEdges !== undefined) options.maxEdges = maxEdges;
  const maxPaths = coerceQueryInteger(body.maxPaths, 'maxPaths', 1, 200);
  if (maxPaths !== undefined) options.maxPaths = maxPaths;
  if (body.includeSessions !== undefined) {
    const includeSessions = coerceQueryBoolean(body.includeSessions, 'includeSessions');
    if (includeSessions !== undefined) options.includeSessions = includeSessions;
  }
  if (body.corpus !== undefined) {
    if (body.corpus !== 'canonical' && body.corpus !== 'fixture' && body.corpus !== 'all') {
      throw new ValidationError('corpus must be canonical, fixture, or all');
    }
    options.corpus = body.corpus;
  }
  return options;
}

export function parseContext(value: unknown): ContextRequest {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['query', 'projectId', 'scope', 'type', 'tag', 'corpus', 'limit', 'budgetChars', 'maxMemories', 'includeHistorical', 'includeApplicability', 'maxEnriched'], 'body');
  if (typeof body.query !== 'string') throw new ValidationError('query must be a string');
  if (body.query.trim().length === 0 || body.query.length > 512) throw new ValidationError('query must contain 1 to 512 characters');
  if (body.includeHistorical !== undefined && typeof body.includeHistorical !== 'boolean') {
    throw new ValidationError('includeHistorical must be a boolean');
  }
  if (body.includeApplicability !== undefined && typeof body.includeApplicability !== 'boolean') {
    throw new ValidationError('includeApplicability must be a boolean');
  }
  // Phase 14 enrichment bound; capped so one request cannot trigger unbounded
  // evolution analysis.
  if (body.maxEnriched !== undefined) integerInRange(body.maxEnriched, 'maxEnriched', 1, 25);
  if (body.projectId !== undefined && body.projectId !== null) uuid(body.projectId, 'projectId');
  if (body.scope !== undefined) enumValue(body.scope, MEMORY_SCOPES, 'scope');
  if (body.type !== undefined) enumValue(body.type, MEMORY_TYPES, 'type');
  if (body.tag !== undefined) requiredString(body.tag, 'tag', MAX_TAG);
  if (body.corpus !== undefined) enumValue(body.corpus, ['canonical', 'fixture', 'all'] as const, 'corpus');
  if (body.limit !== undefined) integerInRange(body.limit, 'limit', 1, 50);
  if (body.budgetChars !== undefined) integerInRange(body.budgetChars, 'budgetChars', 1, 24_000);
  if (body.maxMemories !== undefined) integerInRange(body.maxMemories, 'maxMemories', 1, 25);
  return {
    query: body.query,
    ...(body.projectId !== undefined ? { projectId: body.projectId as string | null } : {}),
    ...(body.scope !== undefined ? { scope: body.scope as Memory['scope'] } : {}),
    ...(body.type !== undefined ? { type: body.type as Memory['type'] } : {}),
    ...(body.tag !== undefined ? { tag: body.tag as string } : {}),
    ...(body.corpus !== undefined ? { corpus: body.corpus as 'canonical' | 'fixture' | 'all' } : {}),
    ...(body.limit !== undefined ? { limit: body.limit as number } : {}),
    ...(body.budgetChars !== undefined ? { budgetChars: body.budgetChars as number } : {}),
    ...(body.maxMemories !== undefined ? { maxMemories: body.maxMemories as number } : {}),
    ...(body.includeHistorical !== undefined ? { includeHistorical: body.includeHistorical as boolean } : {}),
    ...(body.includeApplicability !== undefined ? { includeApplicability: body.includeApplicability as boolean } : {}),
    ...(body.maxEnriched !== undefined ? { maxEnriched: body.maxEnriched as number } : {}),
  };
}

export function parseMemoryQuery(query: Record<string, unknown>): {
  projectId?: string | null;
  scope?: Memory['scope'];
  status?: Memory['status'];
  type?: Memory['type'];
  tag?: string;
  corpus?: 'canonical' | 'fixture' | 'all';
} {
  const result: {
    projectId?: string | null;
    scope?: Memory['scope'];
    status?: Memory['status'];
    type?: Memory['type'];
    tag?: string;
    corpus?: 'canonical' | 'fixture' | 'all';
  } = {};
  if (query.projectId !== undefined) {
    result.projectId = query.projectId === null ? null : uuid(query.projectId, 'projectId');
  }
  if (query.scope !== undefined) result.scope = enumValue(query.scope, MEMORY_SCOPES, 'scope');
  if (query.status !== undefined) result.status = enumValue(query.status, MEMORY_STATUSES, 'status');
  if (query.type !== undefined) result.type = enumValue(query.type, MEMORY_TYPES, 'type');
  if (query.tag !== undefined) result.tag = requiredString(query.tag, 'tag', MAX_TAG);
  if (query.corpus !== undefined) result.corpus = enumValue(query.corpus, ['canonical', 'fixture', 'all'] as const, 'corpus');
  return result;
}

export function parseReuseFeedback(value: unknown): Record<string, unknown> {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['sessionId', 'outcome', 'reuseAction', 'actor', 'note', 'applicabilityStatus'], 'body');
  uuid(body.sessionId, 'sessionId');
  requiredString(body.outcome, 'outcome', 40);
  requiredString(body.reuseAction, 'reuseAction', 40);
  if (body.actor !== undefined) enumValue(body.actor, ['human', 'agent', 'system'] as const, 'actor');
  if (body.note !== undefined) optionalString(body.note, 'note', MAX_NOTE);
  if (body.applicabilityStatus !== undefined) {
    enumValue(body.applicabilityStatus, ['applicable', 'partially_applicable', 'not_applicable', 'uncertain'] as const, 'applicabilityStatus');
  }
  return body;
}

export function parseSessionLimit(value: unknown): number {
  if (value === undefined) return 50;
  if (Array.isArray(value) && value.length !== 1) {
    throw new ValidationError('limit must be a single integer between 1 and 200');
  }
  const raw = Array.isArray(value) ? value[0] : value;
  if (typeof raw !== 'string' || !/^\d+$/.test(raw)) throw new ValidationError('limit must be an integer between 1 and 200');
  const parsed = Number(raw);
  if (parsed < 1 || parsed > 200) throw new ValidationError('limit must be an integer between 1 and 200');
  return parsed;
}

export function assertQueryKeys(query: Record<string, unknown>, allowed: readonly string[]): void {
  const permitted = new Set(allowed);
  const unknown = Object.keys(query).find((key) => !permitted.has(key));
  if (unknown) throw new ValidationError(`query contains unsupported field "${unknown}"`);
}

export function uuid(value: unknown, name: string): string {
  if (typeof value !== 'string' || value.length > MAX_ID || !UUID_PATTERN.test(value)) {
    throw new MalformedIdentifierError(`${name} must be a valid UUID`);
  }
  return value;
}

export function nullableUuid(value: unknown, name: string): string | null {
  return value === null ? null : uuid(value, name);
}

export function uuidParam(value: unknown, name: string): string {
  return uuid(value, name);
}

function parseSource(value: unknown): Memory['sources'][number] {
  const body = objectValue(value, 'source');
  allowedKeys(body, ['id', 'kind', 'role', 'sessionId', 'recordId', 'externalRef', 'excerpt', 'note'], 'source');
  const kind = enumValue(body.kind, ['raw_record', 'human_entry', 'external'] as const, 'source.kind');
  const source: Memory['sources'][number] = {
    id: uuid(body.id, 'source.id'),
    kind,
    role: enumValue(body.role, ['primary', 'supporting'] as const, 'source.role'),
  };
  if (body.sessionId !== undefined) source.sessionId = uuid(body.sessionId, 'source.sessionId');
  if (body.recordId !== undefined) source.recordId = uuid(body.recordId, 'source.recordId');
  if (body.externalRef !== undefined) source.externalRef = optionalString(body.externalRef, 'source.externalRef', MAX_CONTENT);
  if (body.excerpt !== undefined) source.excerpt = optionalString(body.excerpt, 'source.excerpt', 280);
  if (body.note !== undefined) source.note = optionalString(body.note, 'source.note', MAX_NOTE);
  if (kind === 'raw_record' && (!source.sessionId || !source.recordId)) throw new ValidationError('raw_record source requires sessionId and recordId');
  if (kind === 'external' && !source.externalRef) throw new ValidationError('external source requires externalRef');
  return source;
}

function objectValue(value: unknown, name: string): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) throw new ValidationError(`${name} must be a JSON object`);
  return value as Record<string, unknown>;
}

function allowedKeys(value: Record<string, unknown>, keys: readonly string[], name: string): void {
  const allowed = new Set(keys);
  const unknown = Object.keys(value).find((key) => !allowed.has(key));
  if (unknown) throw new ValidationError(`${name} contains unsupported field "${unknown}"`);
}

function requiredString(value: unknown, name: string, max: number): string {
  if (typeof value !== 'string' || value.trim().length === 0 || value.length > max) {
    throw new ValidationError(`${name} must be a non-empty string of at most ${max} characters`);
  }
  return value;
}

function optionalString(value: unknown, name: string, max: number): string {
  if (typeof value !== 'string' || value.length > max) throw new ValidationError(`${name} must be a string of at most ${max} characters`);
  return value;
}

function isoDate(value: unknown, name: string): string {
  if (typeof value !== 'string' || value.length > 64 || Number.isNaN(Date.parse(value))) {
    throw new ValidationError(`${name} must be a valid ISO timestamp`);
  }
  return value;
}

function enumValue<T extends string>(value: unknown, allowed: readonly T[], name: string): T {
  if (typeof value !== 'string' || !allowed.includes(value as T)) {
    throw new ValidationError(`${name} must be one of: ${allowed.join(', ')}`);
  }
  return value as T;
}

function stringArray(value: unknown, name: string, maxItems: number, maxLength: number): string[] {
  if (!Array.isArray(value) || value.length > maxItems) throw new ValidationError(`${name} must be an array of at most ${maxItems} entries`);
  return value.map((entry) => requiredString(entry, `${name}[]`, maxLength));
}

function arrayValue(value: unknown, name: string, maxItems: number): unknown[] {
  if (!Array.isArray(value) || value.length > maxItems) throw new ValidationError(`${name} must be an array of at most ${maxItems} entries`);
  return value;
}

function integerInRange(value: unknown, name: string, min: number, max: number): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < min || value > max) {
    throw new ValidationError(`${name} must be an integer between ${min} and ${max}`);
  }
  return value;
}

const TASK_FINGERPRINT_PATTERN = /^[a-f0-9]{64}$/i;
const TASK_SIGNALS = ['explicit-marker', 'completion-cue', 'unresolved-cue', 'explicit-memory-request'] as const;
const TASK_OUTCOMES = ['completed-like', 'unresolved-like', 'unknown'] as const;
const TASK_LINK_ROLES = ['origin', 'continued', 'referenced'] as const;

function taskFingerprint(value: unknown, name: string): string {
  const text = requiredString(value, name, 64);
  if (!TASK_FINGERPRINT_PATTERN.test(text)) {
    throw new ValidationError(`${name} must be a 64-character hex digest`);
  }
  return text;
}

function taskEvidence(value: unknown): Record<string, unknown> {
  const body = objectValue(value, 'evidence');
  allowedKeys(body, ['recordIds', 'memoryIds', 'decisionCandidateIds'], 'evidence');
  const ids = (field: string): string[] | undefined => {
    if (body[field] === undefined) return undefined;
    const list = arrayValue(body[field], `evidence.${field}`, 500);
    return list.map((entry) => requiredString(entry, `evidence.${field}[]`, 200));
  };
  return {
    ...(body.recordIds === undefined ? {} : { recordIds: ids('recordIds') }),
    ...(body.memoryIds === undefined ? {} : { memoryIds: ids('memoryIds') }),
    ...(body.decisionCandidateIds === undefined
      ? {} : { decisionCandidateIds: ids('decisionCandidateIds') }),
  };
}

export function parseTaskRegister(value: unknown): {
  projectId?: string | null;
  originSessionId: string;
  seqFirst: number;
  seqLastExclusive: number;
  fingerprint: string;
  fingerprintVersion: string;
  assessmentFingerprint?: string;
  assessmentVersion?: number;
  signals?: string[];
  reportedOutcome: string;
  objective?: string;
  evidence?: Record<string, unknown>;
  parentTaskId?: string;
} {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['projectId', 'originSessionId', 'seqFirst', 'seqLastExclusive', 'fingerprint',
    'fingerprintVersion', 'assessmentFingerprint', 'assessmentVersion', 'signals',
    'reportedOutcome', 'objective', 'evidence', 'parentTaskId'], 'body');
  return {
    ...(body.projectId === undefined || body.projectId === null ? {} : {
      projectId: requiredString(body.projectId, 'projectId', 200),
    }),
    originSessionId: requiredString(body.originSessionId, 'originSessionId', 200),
    seqFirst: integerInRange(body.seqFirst, 'seqFirst', 0, 10_000),
    seqLastExclusive: integerInRange(body.seqLastExclusive, 'seqLastExclusive', 1, 10_001),
    fingerprint: taskFingerprint(body.fingerprint, 'fingerprint'),
    fingerprintVersion: requiredString(body.fingerprintVersion, 'fingerprintVersion', 50),
    ...(body.assessmentFingerprint === undefined ? {} : {
      assessmentFingerprint: taskFingerprint(body.assessmentFingerprint, 'assessmentFingerprint'),
    }),
    ...(body.assessmentVersion === undefined ? {} : {
      assessmentVersion: integerInRange(body.assessmentVersion, 'assessmentVersion', 1, 2_147_483_647),
    }),
    ...(body.signals === undefined ? {} : {
      signals: arrayValue(body.signals, 'signals', 20).map((entry) => {
        if (typeof entry !== 'string' || !(TASK_SIGNALS as readonly string[]).includes(entry)) {
          throw new ValidationError('signals must contain only known task signals');
        }
        return entry;
      }),
    }),
    reportedOutcome: (() => {
      if (typeof body.reportedOutcome !== 'string' ||
          !(TASK_OUTCOMES as readonly string[]).includes(body.reportedOutcome)) {
        throw new ValidationError('reportedOutcome must be completed-like, unresolved-like, or unknown');
      }
      return body.reportedOutcome;
    })(),
    ...(body.objective === undefined ? {} : {
      objective: requiredString(body.objective, 'objective', 2_000),
    }),
    ...(body.evidence === undefined ? {} : { evidence: taskEvidence(body.evidence) }),
    ...(body.parentTaskId === undefined ? {} : {
      parentTaskId: requiredString(body.parentTaskId, 'parentTaskId', 200),
    }),
  };
}

export function parseTaskLink(value: unknown): { sessionId: string; role: string } {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['sessionId', 'role'], 'body');
  const role = body.role;
  if (typeof role !== 'string' || !(TASK_LINK_ROLES as readonly string[]).includes(role)) {
    throw new ValidationError('role must be origin, continued, or referenced');
  }
  return { sessionId: requiredString(body.sessionId, 'sessionId', 200), role };
}

export function parseTaskLifecycle(value: unknown): {
  toStatus: string;
  evidence?: Record<string, unknown>;
} {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['toStatus', 'evidence'], 'body');
  if (body.toStatus !== 'completed' && body.toStatus !== 'abandoned') {
    throw new ValidationError('toStatus must be completed or abandoned');
  }
  return {
    toStatus: body.toStatus,
    ...(body.evidence === undefined ? {} : { evidence: taskEvidence(body.evidence) }),
  };
}

const TOPIC_CANDIDATE_STATUSES = [
  'discovered', 'awaiting_review', 'in_review', 'accepted', 'rejected', 'deferred',
] as const;
const HEX_64_PATTERN = /^[a-fA-F0-9]{64}$/;

function topicCandidateHex(value: unknown, name: string): string {
  if (typeof value !== 'string' || !HEX_64_PATTERN.test(value)) {
    throw new ValidationError(`${name} must be a 64-character hex digest`);
  }
  return value;
}

export function parseTopicCandidateRegister(value: unknown): {
  sessionId: string;
  sourceRecordIds: string[];
  title: string;
  summary: string;
  whyDiscussed?: string;
  whyNeeded?: string;
  whyImportant?: string;
  confidence?: number;
  knowledgeHash?: string;
  documentHash?: string;
  coverage?: Record<string, unknown>;
  taskId?: string | null;
} {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['sessionId', 'sourceRecordIds', 'title', 'summary',
    'whyDiscussed', 'whyNeeded', 'whyImportant', 'confidence',
    'knowledgeHash', 'documentHash', 'coverage', 'taskId'], 'body');
  if (!Array.isArray(body.sourceRecordIds) || body.sourceRecordIds.length === 0 ||
      body.sourceRecordIds.length > 500) {
    throw new ValidationError('sourceRecordIds must be a non-empty array with at most 500 entries');
  }
  const sourceRecordIds = body.sourceRecordIds.map((entry) =>
    requiredString(entry, 'sourceRecordIds[]', 200));
  let confidence: number | undefined;
  if (body.confidence !== undefined) {
    if (typeof body.confidence !== 'number' || !Number.isFinite(body.confidence) ||
        body.confidence < 0 || body.confidence > 1) {
      throw new ValidationError('confidence must be a number between 0 and 1');
    }
    confidence = body.confidence;
  }
  let coverage: Record<string, unknown> | undefined;
  if (body.coverage !== undefined) {
    coverage = objectValue(body.coverage, 'coverage');
  }
  return {
    sessionId: requiredString(body.sessionId, 'sessionId', 200),
    sourceRecordIds,
    title: requiredString(body.title, 'title', 300),
    summary: requiredString(body.summary, 'summary', 4000),
    ...(body.whyDiscussed === undefined ? {} : {
      whyDiscussed: requiredString(body.whyDiscussed, 'whyDiscussed', 2000),
    }),
    ...(body.whyNeeded === undefined ? {} : {
      whyNeeded: requiredString(body.whyNeeded, 'whyNeeded', 2000),
    }),
    ...(body.whyImportant === undefined ? {} : {
      whyImportant: requiredString(body.whyImportant, 'whyImportant', 2000),
    }),
    ...(confidence === undefined ? {} : { confidence }),
    ...(body.knowledgeHash === undefined ? {} : {
      knowledgeHash: topicCandidateHex(body.knowledgeHash, 'knowledgeHash'),
    }),
    ...(body.documentHash === undefined ? {} : {
      documentHash: topicCandidateHex(body.documentHash, 'documentHash'),
    }),
    ...(coverage === undefined ? {} : { coverage }),
    ...(body.taskId === undefined || body.taskId === null ? {} : {
      taskId: requiredString(body.taskId, 'taskId', 200),
    }),
    ...(body.taskId === null ? { taskId: null } : {}),
  };
}

export function parseTopicCandidateReview(value: unknown): {
  toStatus: string;
  actor?: string;
  note?: string;
} {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['toStatus', 'actor', 'note'], 'body');
  if (typeof body.toStatus !== 'string' ||
      !(TOPIC_CANDIDATE_STATUSES as readonly string[]).includes(body.toStatus)) {
    throw new ValidationError(
      'toStatus must be discovered, awaiting_review, in_review, accepted, rejected, or deferred',
    );
  }
  return {
    toStatus: body.toStatus,
    ...(body.actor === undefined ? {} : { actor: requiredString(body.actor, 'actor', 200) }),
    ...(body.note === undefined ? {} : { note: optionalString(body.note, 'note', 2000) }),
  };
}

export function parseTopicCandidateTaskAssociation(value: unknown): { taskId: string | null } {
  const body = objectValue(value, 'body');
  allowedKeys(body, ['taskId'], 'body');
  if (body.taskId === undefined || body.taskId === null) return { taskId: null };
  return { taskId: requiredString(body.taskId, 'taskId', 200) };
}

export function parseTopicCandidateListQuery(query: Record<string, unknown>): {
  status?: string;
  projectId?: string | null;
  sessionId?: string;
  taskId?: string | null;
  limit?: number;
} {
  assertQueryKeys(query, ['status', 'projectId', 'sessionId', 'taskId', 'limit']);
  const single = (value: unknown): string | undefined => {
    if (value === undefined) return undefined;
    if (Array.isArray(value)) {
      if (value.length !== 1) throw new ValidationError('query parameter must be a single value');
      const first = value[0];
      if (typeof first !== 'string') throw new ValidationError('query parameter must be a string');
      return first;
    }
    if (typeof value !== 'string') throw new ValidationError('query parameter must be a string');
    return value;
  };
  const rawStatus = single(query.status);
  if (rawStatus !== undefined) {
    const parts = rawStatus.split(',').map((part) => part.trim()).filter((part) => part.length > 0);
    if (parts.length === 0) throw new ValidationError('status must name at least one review status');
    const known = new Set<string>([...TOPIC_CANDIDATE_STATUSES, 'undecided']);
    for (const part of parts) {
      if (!known.has(part)) {
        throw new ValidationError(
          'status must be undecided or a comma-separated list of discovered, awaiting_review, in_review, accepted, rejected, deferred',
        );
      }
    }
    if (parts.includes('undecided') && parts.length > 1) {
      throw new ValidationError('status "undecided" cannot be combined with other statuses');
    }
  }
  const rawProjectId = single(query.projectId);
  const rawSessionId = single(query.sessionId);
  const rawTaskId = single(query.taskId);
  const rawLimit = single(query.limit);
  let limit: number | undefined;
  if (rawLimit !== undefined) {
    if (!/^\d+$/.test(rawLimit)) throw new ValidationError('limit must be an integer between 1 and 500');
    limit = Number(rawLimit);
    if (limit < 1 || limit > 500) throw new ValidationError('limit must be an integer between 1 and 500');
  }
  return {
    ...(rawStatus === undefined ? {} : { status: rawStatus }),
    ...(rawProjectId === undefined ? {} : { projectId: rawProjectId }),
    ...(rawSessionId === undefined ? {} : { sessionId: rawSessionId }),
    ...(rawTaskId === undefined ? {} : { taskId: rawTaskId }),
    ...(limit === undefined ? {} : { limit }),
  };
}
