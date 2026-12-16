/** Thin HTTP surface over application services; providers and repositories are composed here. */
import express, { type Express, type NextFunction, type Request, type Response } from 'express';
import { timingSafeEqual } from 'node:crypto';
import type {
  EmbeddingPort,
  LLMExtractionPort,
  MemoryAtlasStore,
  MemoryEmbeddingRepository,
} from '../application/ports';
import type { ContextApplicabilitySource, SessionSynthesisPort } from '../application/ports';
import {
  ConflictError,
  DomainValidationError,
  EmbeddingProviderError,
  ForbiddenError,
  LLMProviderError,
  MalformedIdentifierError,
  NotFoundError,
  UnauthorizedError,
  ValidationError,
} from '../application/errors';
import { AiExtractionService } from '../application/services/aiExtractionService';
import { ApplicabilityService } from '../application/services/applicabilityService';
import { ReuseFeedbackService } from '../application/services/reuseFeedbackService';
import { MemoryDecisionService, proposalTtlMsFromEnv } from '../application/services/memoryDecisionService';
import { MemoryQualificationService } from '../application/services/qualificationService';
import { MemoryRelationshipService } from '../application/services/relationshipService';
import {
  LifecycleService,
} from '../application/services/lifecycleService';
import { ContextCompilationService } from '../application/services/contextCompilationService';
import { MemoryEmbeddingService } from '../application/services/memoryEmbeddingService';
import { MemoryExtractionService } from '../application/services/memoryExtractionService';
import { MemoryQueryService } from '../application/services/memoryQueryService';
import { MemoryRetrievalService } from '../application/services/memoryRetrievalService';
import {
  hybridSearchConfigFromEnv,
  MemoryHybridSearchService,
} from '../application/services/memoryHybridSearchService';
import { selectSessionUnderstandingProvider } from '../infrastructure/llm/selectUnderstandingProvider';
import { selectSessionSynthesisProvider } from '../infrastructure/llm/selectSessionSynthesisProvider';
import { selectApplicabilityProvider } from '../infrastructure/llm/selectApplicabilityProvider';
import { selectQualificationProvider } from '../infrastructure/llm/selectQualificationProvider';
import { selectRelationshipProvider } from '../infrastructure/llm/selectRelationshipProvider';
import { createMemoryReuseFeedbackRepository, createMemoryDecisionRepository } from '../infrastructure/database/repositories';
import { getPool } from '../infrastructure/database/connection';
import { SessionIngestionService } from '../application/services/sessionIngestionService';
import { SessionResumeService } from '../application/services/sessionResumeService';
import { TaskService } from '../application/services/taskService';
import { TaskResumeService } from '../application/services/taskResumeService';
import { PostgresTaskRepository } from '../infrastructure/database/repositories/taskRepository';
import { TopicCandidateLedgerService } from '../application/services/topicCandidateLedgerService';
import { PostgresTopicCandidateRepository } from '../infrastructure/database/repositories/topicCandidateRepository';
import { reconstructSession } from '../application/services/sessionReconstructionService';
import {
  SessionUnderstandingOrchestrationService,
} from '../application/services/sessionUnderstandingOrchestrationService';
import type { SessionUnderstandingPort } from '../application/ports';
import type { KnowledgeEvolutionPort, KnowledgeEvolutionReadPort, ContextIntelligenceOptions, KnowledgeGraphReadPort } from '../application/ports';
import { AgentRequestUnderstandingService } from '../application/services/agentRequestUnderstandingService';
import { ContextEnrichmentService } from '../application/services/contextEnrichmentService';
import { KnowledgeEvolutionContextSource, MemoryRelationshipContextSource } from '../application/services/contextIntelligenceSources';
import { KnowledgeGraphService } from '../application/services/knowledgeGraphService';
import { KnowledgeGraphContextSource } from '../application/services/contextIntelligenceGraph';
import { createKnowledgeGraphRepository } from '../infrastructure/database/repositories';
import { KnowledgeEvolutionService } from '../application/services/knowledgeEvolutionService';
import { renderKnowledgeEvolutionMarkdown } from '../application/services/knowledgeEvolutionArtifact';
import { selectKnowledgeEvolutionProvider } from '../infrastructure/llm/selectKnowledgeEvolutionProvider';
import { createKnowledgeEvolutionRepository } from '../infrastructure/database/repositories';
import { MemoryTransitionError } from '../../../src/domain';
import {
  parseContext,
  parseDecision,
  parseExternalDecision,
  parseExternalProposal,
  parsePresentedExternalProposal,
  parseExpireStaleBody,
  parseTaskRegister,
  parseTaskLink,
  parseTaskLifecycle,
  parseTopicCandidateListQuery,
  parseTopicCandidateRegister,
  parseTopicCandidateReview,
  parseTopicCandidateTaskAssociation,
  parseKnowledgeGraphQuery,
  parseFeature,
  parseLifecycle,
  parseMemory,
  parseMemoryQuery,
  parseProject,
  parseRelationship,
  parseReuseFeedback,
  parseSearch,
  assertQueryKeys,
  parseSessionIngestion,
  parseSessionLimit,
  parseUnderstanding,
  parseTransientUnderstanding,
  parseUnderstandRange,
  uuidParam,
} from './requestValidation';
import { HybridContextMemorySource } from '../application/services/hybridContextSource';

export interface EmbeddingStack {
  provider: EmbeddingPort;
  repository: MemoryEmbeddingRepository;
}

export function createApiServer(
  store: MemoryAtlasStore,
  llm: LLMExtractionPort,
  embeddings: EmbeddingStack,
  understanding?: SessionUnderstandingPort,
  applicability?: ContextApplicabilitySource,
  apiToken?: string,
  sessionSynthesis?: SessionSynthesisPort,
  knowledgeEvolutionReader?: KnowledgeEvolutionReadPort,
  knowledgeEvolutionProvider?: KnowledgeEvolutionPort | null,
  contextIntelligence?: ContextIntelligenceOptions | null,
  knowledgeGraphReader?: KnowledgeGraphReadPort,
): Express {
  const app = express();
  app.disable('x-powered-by');
  app.use((_req: Request, res: Response, next: NextFunction) => {
    res.setHeader('X-Content-Type-Options', 'nosniff');
    res.setHeader('X-Frame-Options', 'DENY');
    res.setHeader('Referrer-Policy', 'no-referrer');
    res.setHeader('Cache-Control', 'no-store');
    next();
  });
  app.use(express.json({ limit: '2mb' }));
  if (apiToken) {
    app.use('/api', (req, res, next) => {
      if (hasValidBearerToken(req, apiToken)) {
        next();
        return;
      }
      res.status(401).json({ error: 'unauthorized', message: 'Authentication is required' });
    });
  }

  const ingestion = new SessionIngestionService(store);
  const extraction = new MemoryExtractionService(store);
  const resumeService = new SessionResumeService(store, createMemoryDecisionRepository());
  const taskService = new TaskService(store, new PostgresTaskRepository());
  const taskResumeService = new TaskResumeService(store, new PostgresTaskRepository(), createMemoryDecisionRepository());
  // Durable topic-candidate ledger (P5-08C). Candidates are bookkeeping over
  // session evidence; registration, review, and task association never
  // approve, persist, or mutate memories, proposals, or decisions.
  const topicCandidates = new TopicCandidateLedgerService(
    store, new PostgresTopicCandidateRepository(), new PostgresTaskRepository(),
  );  const lifecycle = new LifecycleService(store);
  const queries = new MemoryQueryService(store);
  const aiExtraction = new AiExtractionService(store, llm, () => crypto.randomUUID());
  // Derived-data services sit beside the canonical store; indexing is
  // best-effort and never changes Memory approval.
  const indexing = new MemoryEmbeddingService(store, embeddings.repository, embeddings.provider);
  const retrieval = new MemoryRetrievalService(store, embeddings.repository, embeddings.provider);
  // Hybrid search combines lexical and semantic retrieval without mutating Memory.
  const hybridSearch = new MemoryHybridSearchService(store, retrieval, hybridSearchConfigFromEnv());
  // Session understanding returns transient candidates; analysis providers
  // are selected through the configured environment.
  const sessionUnderstanding = new SessionUnderstandingOrchestrationService(
    store,
    understanding ?? selectSessionUnderstandingProvider(),
    () => crypto.randomUUID(),
    new MemoryQualificationService(selectQualificationProvider()),
    new MemoryRelationshipService(selectRelationshipProvider()),
    sessionSynthesis ?? selectSessionSynthesisProvider(),
  );
  // Phase 13 knowledge evolution is read-only and optional. The deterministic
  // layer works with no provider at all; the provider only adds `extended`
  // interpretation and is never trusted with an `observed` claim.
  const knowledgeEvolution = new KnowledgeEvolutionService(
    store,
    knowledgeEvolutionReader ?? createKnowledgeEvolutionRepository(),
    // `null` explicitly disables the provider (deterministic-only mode),
    // matching the other optional analysis seams in this server.
    knowledgeEvolutionProvider === undefined
      ? selectKnowledgeEvolutionProvider()
      : (knowledgeEvolutionProvider ?? undefined),
  );
  // PHASE 15: bounded, read-only knowledge graph view. Derived intelligence over
  // existing evidence; this endpoint has no write path and cannot mutate
  // Memory, relationships, or lifecycle.
  app.get('/api/knowledge-graph/:memoryId', async (req, res) => {
    const memoryId = uuidParam(req.params.memoryId, 'memoryId');
    const options = parseKnowledgeGraphQuery(req.query);
    const memory = await store.memories.getById(memoryId);
    if (memory === null) {
      res.status(404).json({ error: 'not_found' });
      return;
    }
    // Project scope is taken from the Memory itself, never from caller input,
    // so traversal can never leave the Memory's own project boundary.
    const snapshot = await knowledgeGraph.snapshot([memoryId], {
      ...options,
      projectId: memory.projectId,
    });
    res.json(snapshot);
  });

  // Context compilation is read-only and consumes the configured retrieval
  // source; applicability annotations are optional derived analysis.
  // PHASE 14: request understanding + bounded evolution/relationship
  // enrichment compose BESIDE retrieval. Neither can filter or reorder the
  // existing hybrid result, and neither can mutate canonical knowledge.
  // PHASE 14 REMEDIATION (G1): the compile source is now the hybrid ranker
  // behind the same port, so agent context benefits from the existing lexical
  // + semantic intelligence (exact titles, documented formula, similarity
  // floor) while governance validation stays inside the retrieval source.
  const knowledgeGraph = new KnowledgeGraphService(
    knowledgeGraphReader ?? createKnowledgeGraphRepository(store, knowledgeEvolution),
  );
  const contextCompiler = new ContextCompilationService(
    new HybridContextMemorySource(store, retrieval, hybridSearchConfigFromEnv()),
    applicability ?? new ApplicabilityService(selectApplicabilityProvider()),
    contextIntelligence === null
      ? undefined
      : (contextIntelligence ?? {
        requestUnderstanding: {
          understand: (text: string, opts: { projectScope?: string | null }) =>
            new AgentRequestUnderstandingService().understand(text, opts),
        },
        enrichment: new ContextEnrichmentService(
          new KnowledgeEvolutionContextSource(knowledgeEvolution),
          new MemoryRelationshipContextSource(
            (memoryId: string) => store.relationships.listForMemory(memoryId),
          ),
        ),
        // PHASE 15: the graph EXPANDS from Phase 14 seeds; it never replaces retrieval.
        graph: new KnowledgeGraphContextSource(
          (seedIds: string[], opts: { maxDepth: number }) =>
            knowledgeGraph.snapshot(seedIds, { maxDepth: opts.maxDepth, includeSessions: false }),
        ),
      }),
    async (projectId) => (await store.projects.getById(projectId))?.name ?? null,
  );

  app.get('/health', (_req: Request, res: Response) => {
    res.json({ status: 'ok', service: 'memory-atlas-api' });
  });

  app.get('/ready', async (_req: Request, res: Response) => {
    try {
      await getPool().query('SELECT 1');
      res.json({ status: 'ready', service: 'memory-atlas-api' });
    } catch {
      res.status(503).json({ status: 'not_ready', service: 'memory-atlas-api' });
    }
  });

  // --- Projects & features -------------------------------------------------
  app.post('/api/projects', async (req, res) => {
    const project = parseProject(req.body);
    await store.projects.create(project);
    res.status(201).json(await store.projects.getById(project.id));
  });

  app.get('/api/projects', async (_req, res) => {
    res.json(await store.projects.list());
  });

  app.get('/api/projects/:id', async (req, res) => {
    res.json(await queries.requireProject(uuidParam(req.params.id, 'projectId')));
  });

  app.post('/api/features', async (req, res) => {
    const feature = parseFeature(req.body);
    await queries.requireProject(feature.projectId);
    await store.features.create(feature);
    res.status(201).json(feature);
  });

  // --- Sessions (controlled ingestion) ------------------------------------
  app.post('/api/sessions', async (req, res) => {
    const body = parseSessionIngestion(req.body);
    const result = await ingestion.ingest(body);
    res.status(201).json(result);
  });

  // Read-only captured-session archive.
  app.get('/api/sessions', async (req, res) => {
    assertQueryKeys(req.query as Record<string, unknown>, ['limit']);
    const limit = parseSessionLimit(req.query.limit);
    const sessions = await store.sessions.listRecent(limit);
    const withCounts = await Promise.all(sessions.map(async (session) => ({
      id: session.id,
      title: session.title,
      kind: session.kind,
      originTool: session.originTool ?? null,
      understandingStatus: session.understandingStatus,
      projectId: session.projectId,
      startedAt: session.startedAt,
      endedAt: session.endedAt ?? null,
      recordCount: (await store.rawRecords.listBySession(session.id)).length,
    })));
    res.json(withCounts);
  });

  app.get('/api/sessions/:id', async (req, res) => {
    res.json(await ingestion.getSessionWithRecords(uuidParam(req.params.id, 'sessionId')));
  });

  app.get('/api/sessions/:id/reconstruction', async (req, res) => {
    const input = await ingestion.getSessionWithRecords(uuidParam(req.params.id, 'sessionId'));
    res.json(reconstructSession(input.session, input.records));
  });

  // Read-only session/task resume bundle for new sessions. Composes existing
  // evidence only; performs no writes, approvals, proposals, or indexing.
  app.get('/api/sessions/:id/resume', async (req, res) => {
    res.json(await resumeService.resume(uuidParam(req.params.id, 'sessionId')));
  });

  // Durable task continuity (P5-08B). Tasks are bookkeeping over evidence;
  // registration, linking, and lifecycle transitions never approve, persist,
  // or mutate memories, proposals, or decisions.
  app.post('/api/tasks/register', async (req, res) => {
    res.status(201).json(await taskService.registerTask(parseTaskRegister(req.body)));
  });

  app.post('/api/tasks/:taskId/sessions', async (req, res) => {
    const body = parseTaskLink(req.body);
    res.status(201).json(await taskService.linkSession(req.params.taskId, body.sessionId, body.role));
  });

  app.post('/api/tasks/:taskId/lifecycle', async (req, res) => {
    const body = parseTaskLifecycle(req.body);
    res.json(await taskService.transitionStatus(req.params.taskId, body.toStatus, body.evidence));
  });

  app.get('/api/tasks/:taskId/resume', async (req, res) => {
    res.json(await taskResumeService.resumeTask(uuidParam(req.params.taskId, 'taskId')));
  });

  // Durable topic-candidate ledger (P5-08C). All routes are bookkeeping over
  // validated session evidence; none approve, persist, or mutate Memory.
  app.post('/api/topic-candidates/register', async (req, res) => {
    res.status(201).json(await topicCandidates.registerCandidate(parseTopicCandidateRegister(req.body)));
  });

  app.get('/api/topic-candidates', async (req, res) => {
    const query = parseTopicCandidateListQuery(req.query as Record<string, unknown>);
    const status = query.status === undefined
      ? undefined
      : query.status === 'undecided'
        ? ('undecided' as const)
        : query.status.includes(',')
          ? query.status.split(',').map((part) => part.trim()) as
            import('../application/ports').TopicCandidateStatus[]
          : query.status as import('../application/ports').TopicCandidateStatus;
    res.json(await topicCandidates.listCandidates({
      ...(status === undefined ? {} : { status }),
      ...(query.projectId === undefined ? {} : { projectId: query.projectId }),
      ...(query.sessionId === undefined ? {} : { sessionId: query.sessionId }),
      ...(query.taskId === undefined ? {} : { taskId: query.taskId }),
      ...(query.limit === undefined ? {} : { limit: query.limit }),
    }));
  });

  app.get('/api/topic-candidates/:candidateId', async (req, res) => {
    res.json(await topicCandidates.getCandidate(uuidParam(req.params.candidateId, 'candidateId')));
  });

  app.get('/api/topic-candidates/:candidateId/reviews', async (req, res) => {
    res.json(await topicCandidates.getReviewHistory(uuidParam(req.params.candidateId, 'candidateId')));
  });

  app.post('/api/topic-candidates/:candidateId/review', async (req, res) => {
    const body = parseTopicCandidateReview(req.body);
    res.json(await topicCandidates.reviewCandidate(
      uuidParam(req.params.candidateId, 'candidateId'), body,
    ));
  });

  app.post('/api/topic-candidates/:candidateId/task', async (req, res) => {
    const body = parseTopicCandidateTaskAssociation(req.body);
    res.json(await topicCandidates.associateTask(
      uuidParam(req.params.candidateId, 'candidateId'), body,
    ));
  });

  app.post('/api/sessions/:id/understanding', async (req, res) => {
    const body = parseUnderstanding(req.body);
    res.json(await ingestion.recordUnderstanding(
      uuidParam(req.params.id, 'sessionId'),
      body.status,
      body.summary,
    ));
  });

  // AI extraction proposes candidates and never persists them.
  app.post('/api/sessions/:id/extract', async (req, res) => {
    const outcome = await aiExtraction.extractFromSession(uuidParam(req.params.id, 'sessionId'));
    res.json(outcome);
  });

  // Session understanding validates provider proposals against curated evidence
  // and returns transient TopicCandidates.
  app.post('/api/sessions/:id/understand', async (req, res) => {
    res.json(await sessionUnderstanding.understand(uuidParam(req.params.id, 'sessionId')));
  });

  // PHASE 16 STAGE 2C: task-slice understanding runs the same transient
  // pipeline over one finalized record range. Unresolvable ranges fail
  // explicitly here — never silently widened to the whole session.
  app.post('/api/sessions/:id/understand-range', async (req, res) => {
    const body = parseUnderstandRange(req.body);
    res.json(await sessionUnderstanding.understandRange(
      uuidParam(req.params.id, 'sessionId'),
      body.seqFirst,
      body.seqLastExclusive,
    ));
  });

  // Analyze an OpenCode topic slice without adding it to the durable session
  // archive. Only approved proposals use a separate governed write path.
  app.post('/api/session-understanding/preview', async (req, res) => {
    const body = parseTransientUnderstanding(req.body);
    res.json(await sessionUnderstanding.understandTransient(body));
  });

  // --- Memories (extraction approval + queries) ----------------------------
  app.post('/api/memories', async (req, res) => {
    const raw = req.body as Record<string, unknown> | null;
    if (!raw || typeof raw !== 'object' || Array.isArray(raw) || raw.origin !== 'human') {
      throw new ForbiddenError('Direct Memory creation requires explicit human origin');
    }
    const memory = parseMemory(req.body);
    if (memory.origin !== 'human') {
      throw new ForbiddenError('AI-derived Memory must use the human decision endpoint');
    }
    if (memory.status !== 'active') {
      throw new ValidationError('new Memory must have status active');
    }
    const approved = await extraction.extract(memory);
    await indexAfterApproval(approved.id, indexing, embeddings.provider.identity);
    res.status(201).json(approved);
  });

  app.get('/api/memories/:id', async (req, res) => {
    res.json(await extraction.get(uuidParam(req.params.id, 'memoryId')));
  });

  // Phase 13 read-only knowledge evolution. Derived and advisory: this endpoint
  // has no write path, so it cannot mutate Memory lifecycle, relationships, or
  // embeddings. It reports what evidence exists, not what is true.
  app.get('/api/memories/:id/evolution', async (req, res) => {
    const memoryId = uuidParam(req.params.id, 'memoryId');
    const result = await knowledgeEvolution.analyze(memoryId, {
      corpus: (req.query.corpus === 'fixture' || req.query.corpus === 'all' ? req.query.corpus : 'canonical'),
    });
    const memory = await store.memories.getById(memoryId);
    res.json({ ...result, markdown: memory === null ? undefined : renderKnowledgeEvolutionMarkdown(result, memory.title) });
  });

  // Explicit on-demand indexing for one Memory.
  app.post('/api/memories/:id/embed', async (req, res) => {
    res.json(await indexing.indexMemory(uuidParam(req.params.id, 'memoryId')));
  });

  // Hybrid search accepts lexical/semantic scores and the corpus filter;
  // production requests default to the canonical corpus.
  app.post('/api/memories/search', async (req, res) => {
    const body = parseSearch(req.body);
    res.json(await hybridSearch.search({ ...body, corpus: body.corpus ?? 'canonical' }));
  });

  // Context compilation returns a bounded package; delivery is handled by
  // the agent-capture boundary.
  app.post('/api/context/compile', async (req, res) => {
    const body = parseContext(req.body);
    res.json(await contextCompiler.compile({ ...body, corpus: body.corpus ?? 'canonical' }));
  });

  app.get('/api/memories', async (req, res) => {
    assertQueryKeys(req.query as Record<string, unknown>, ['projectId', 'scope', 'status', 'type', 'tag', 'corpus']);
    const queryValue = (name: string): string | undefined => {
      const value = req.query[name];
      if (value === undefined) return undefined;
      if (typeof value !== 'string') throw new ValidationError(`${name} must be a single query value`);
      return value;
    };
    const projectId = queryValue('projectId');
    const corpus = queryValue('corpus') ?? 'canonical';
    res.json(await queries.listMemories(parseMemoryQuery({
      ...(projectId !== undefined ? { projectId: projectId === 'null' ? null : projectId } : {}),
      ...(queryValue('scope') !== undefined ? { scope: queryValue('scope') } : {}),
      ...(queryValue('status') !== undefined ? { status: queryValue('status') } : {}),
      ...(queryValue('type') !== undefined ? { type: queryValue('type') } : {}),
      ...(queryValue('tag') !== undefined ? { tag: queryValue('tag') } : {}),
      corpus,
    })));
  });

  app.post('/api/memories/:id/lifecycle', async (req, res) => {
    const body = parseLifecycle(req.body);
    res.json(await lifecycle.applyTransition(
      uuidParam(req.params.id, 'memoryId'),
      body.to,
      body.actor,
    ));
  });

  app.get('/api/memories/:id/relationships', async (req, res) => {
    const memoryId = uuidParam(req.params.id, 'memoryId');
    const memory = await store.memories.getById(memoryId);
    if (!memory) throw new NotFoundError('Memory', memoryId);
    res.json(await store.relationships.listForMemory(memoryId));
  });

  // Reuse feedback records evidence after delivery; it never mutates Memory,
  // changes retrieval, or alters lifecycle state.
  const reuseFeedback = new ReuseFeedbackService(store, createMemoryReuseFeedbackRepository());

  app.post('/api/memories/:id/reuse-feedback', async (req, res) => {
    const body = parseReuseFeedback(req.body);
    res.status(201).json(await reuseFeedback.submit({
      memoryId: uuidParam(req.params.id, 'memoryId'),
      sessionId: body.sessionId,
      outcome: body.outcome,
      reuseAction: body.reuseAction,
      ...(body.actor !== undefined ? { actor: body.actor } : {}),
      ...(body.note !== undefined ? { note: body.note } : {}),
      ...(body.applicabilityStatus !== undefined
        ? { applicabilityStatus: body.applicabilityStatus } : {}),
    }));
  });

  app.get('/api/memories/:id/reuse-feedback', async (req, res) => {
    res.json(await reuseFeedback.listForMemory(uuidParam(req.params.id, 'memoryId')));
  });

  // Human decisions are the explicit governance boundary: rejected/deferred
  // decisions create nothing; approval uses the authorized extraction path.
  const memoryDecisions = new MemoryDecisionService(
    store,
    createMemoryDecisionRepository(),
    new MemoryExtractionService(store),
    { proposalTtlMs: proposalTtlMsFromEnv() },
  );

  app.post('/api/sessions/:id/decisions', async (req, res) => {
    const body = parseDecision(req.body);
    const result = await memoryDecisions.decide(
      uuidParam(req.params.id, 'sessionId'),
      body,
    );
    if (result.memory) {
      await indexAfterApproval(result.memory.id, indexing, embeddings.provider.identity);
    }
    res.status(201).json(result);
  });

  app.post('/api/external-session-decisions', async (req, res) => {
    const body = parseExternalDecision(req.body);
    const result = await memoryDecisions.decideExternal(body.externalRef, {
      ...body.decision,
      ...(body.proposalVersion === undefined ? {} : { proposalVersion: body.proposalVersion }),
    });
    if (result.memory) {
      await indexAfterApproval(result.memory.id, indexing, embeddings.provider.identity);
    }
    res.status(201).json(result);
  });

  // Native OpenCode proposal lifecycle. A proposal is durably registered
  // before the plugin asks the human; the same ledger row becomes the final
  // decision inside the governed write transaction.
  app.post('/api/external-session-proposals', async (req, res) => {
    const body = parseExternalProposal(req.body);
    res.status(201).json(await memoryDecisions.registerExternalProposal(body));
  });

  app.get('/api/external-session-proposals/:sessionId', async (req, res) => {
    const sessionId = req.params.sessionId;
    if (typeof sessionId !== 'string' || !/^ses_[A-Za-z0-9_-]+$/.test(sessionId)) {
      throw new ValidationError('sessionId must be an OpenCode session id');
    }
    res.json(await memoryDecisions.listPendingForExternalSession(sessionId));
  });

  app.post('/api/external-session-proposals/:candidateId/presented', async (req, res) => {
    const candidateId = req.params.candidateId;
    if (typeof candidateId !== 'string' || !/^[a-f0-9]{64}$/i.test(candidateId)) {
      throw new ValidationError('candidateId must be a SHA-256 proposal identity');
    }
    const body = parsePresentedExternalProposal(req.body);
    const updated = await memoryDecisions.markExternalProposalPresented(
      body.externalRef,
      candidateId,
      body.proposalVersion,
    );
    if (!updated) throw new ConflictError('proposal is no longer pending at the requested version');
    res.status(204).end();
  });

  // Terminal proposal expiry sweep. Transitions stale pending proposals to
  // `expired`: never approves, never creates a Memory, preserves audit.
  // Idempotent and restart-safe; already-terminal rows are skipped.
  app.post('/api/external-session-proposals/expire-stale', async (req, res) => {
    const body = parseExpireStaleBody(req.body);
    res.json(await memoryDecisions.expireStaleProposals(body));
  });

  app.get('/api/sessions/:id/decisions', async (req, res) => {
    res.json(await memoryDecisions.listForSession(uuidParam(req.params.id, 'sessionId')));
  });

  // --- Relationships --------------------------------------------------------
  app.post('/api/relationships', async (req, res) => {
    const relationship = parseRelationship(req.body);
    if (relationship.type === 'supersedes') {
      await lifecycle.applySupersedence(relationship);
    } else {
      await store.relationships.create(relationship);
    }
    res.status(201).json(relationship);
  });

  app.get('/api/graph', async (req, res) => {
    assertQueryKeys(req.query as Record<string, unknown>, []);
    res.json(await queries.getGraph());
  });

  // --- Error mapping --------------------------------------------------------
  app.use((_req: Request, res: Response) => {
    res.status(404).json({ error: 'not_found', message: 'Route not found' });
  });

  const errorHandler = (
    error: Error & { type?: string; status?: number; statusCode?: number; code?: string },
    _req: Request,
    res: Response,
    next: NextFunction,
  ): void => {
    if (res.headersSent) {
      next(error);
      return;
    }
    if (error instanceof UnauthorizedError) {
      res.status(401).json({ error: 'unauthorized', message: error.message });
      return;
    }
    if (error instanceof ForbiddenError) {
      res.status(403).json({ error: 'forbidden', message: error.message });
      return;
    }
    if (error?.type === 'entity.parse.failed') {
      res.status(400).json({ error: 'malformed_json', message: 'Malformed JSON request body' });
      return;
    }
    if (error?.type === 'entity.too.large') {
      res.status(413).json({ error: 'payload_too_large', message: 'Request body is too large' });
      return;
    }
    if (error?.type === 'encoding.unsupported' || error?.type === 'charset.unsupported') {
      res.status(415).json({ error: 'unsupported_media_type', message: 'Unsupported request encoding' });
      return;
    }
    if (error instanceof NotFoundError) {
      res.status(404).json({ error: 'not_found', message: error.message });
      return;
    }
    if (error instanceof DomainValidationError) {
      res.status(422).json({
        error: 'domain_validation_failed',
        violations: error.violations,
        message: error.message,
      });
      return;
    }
    if (error instanceof MemoryTransitionError) {
      res.status(422).json({ error: 'illegal_transition', message: error.message });
      return;
    }
    if (error instanceof MalformedIdentifierError) {
      res.status(400).json({ error: 'malformed_identifier', message: error.message });
      return;
    }
    if (error instanceof ValidationError) {
      res.status(400).json({ error: 'validation_failed', message: error.message });
      return;
    }
    if (error instanceof ConflictError) {
      res.status(409).json({ error: 'conflict', message: error.message });
      return;
    }
    if (error instanceof LLMProviderError) {
      const status = error.kind === 'timeout' ? 504 : error.kind === 'rate_limit' ? 429 : 502;
      res.status(status).json({
        error: `llm_${error.kind}`,
        provider: error.provider ?? null,
        message: 'LLM provider request failed',
      });
      return;
    }
    if (error instanceof EmbeddingProviderError) {
      const status = error.kind === 'timeout' ? 504
        : error.kind === 'rate_limit' ? 429
        : error.kind === 'unavailable' ? 502
        : 500;
      res.status(status).json({
        error: `embedding_${error.kind}`,
        provider: error.provider ?? null,
        message: 'Embedding provider request failed',
      });
      return;
    }
    const message = typeof error?.message === 'string' ? error.message : '';
    const code = typeof error?.code === 'string' ? error.code : undefined;
    if (code === '23505' || /duplicate key/i.test(message)) {
      res.status(409).json({ error: 'conflict', message: 'The request conflicts with existing data' });
      return;
    }
    if (code === '22P02' || /invalid input syntax/i.test(message)) {
      res.status(400).json({ error: 'malformed_identifier', message: 'A supplied identifier is invalid' });
      return;
    }
    if (code === '23502' || code === '23503' || code === '23514' || /violates (foreign key|check|not null)/i.test(message)) {
      res.status(422).json({ error: 'integrity_violation', message: 'The request violates a data integrity rule' });
      return;
    }
    console.error('[api] unhandled error', { name: error?.name ?? 'unknown', code });
    res.status(500).json({ error: 'internal_error', message: 'Unexpected failure' });
  };
  app.use(errorHandler);

  return app;
}

async function indexAfterApproval(
  memoryId: string,
  indexing: MemoryEmbeddingService,
  identity: { provider: string; model: string },
): Promise<void> {
  try {
    await indexing.indexMemory(memoryId);
  } catch (error) {
    const kind = error instanceof EmbeddingProviderError ? error.kind : 'unexpected';
    console.warn(`[embedding_failed] memory=${memoryId} provider=${identity.provider} model=${identity.model} kind=${kind}`);
  }
}

function hasValidBearerToken(req: Request, expectedToken: string): boolean {
  const header = req.header('authorization');
  const match = typeof header === 'string' ? /^Bearer\s+(.+)$/i.exec(header) : null;
  if (!match) return false;
  const actual = Buffer.from(match[1]);
  const expected = Buffer.from(expectedToken);
  return actual.length === expected.length && timingSafeEqual(actual, expected);
}
