use std::path::{Path, PathBuf};
use std::sync::Arc;

use ma_identity::{DecisionActionKind, VerifiedDecision};

use crate::error::StorageError;
use crate::ids::{new_uuid7, validate_id};
use crate::markdown::{atomic_write_path, serialize, sync_dir, MarkdownRepository};
use crate::model::{
    compute_and_set_hash, computed_hash, now_rfc3339, Frontmatter, Lifecycle, MemoryRecord,
    Provenance, Relationship, Scope, HASH_ALGORITHM, SCHEMA_VERSION,
};
use crate::operational::{
    IndexJobRow, NewAudit, NewDecision, NewSettlementOp, OperationalStore, RegistryUpsert,
    SettlementOpRow,
};

/// Default expected approval audience when none is configured explicitly.
pub const DEFAULT_AUDIENCE: &str = "memory-atlas-approval";

/// Derived index sink. Implementations embed and upsert one memory. Errors
/// here never fail canonical settlement.
pub trait IndexSink: Send + Sync {
    fn index_memory(&self, record: &MemoryRecord) -> Result<(), String>;
}

/// Settlement state machine. Only forward transitions are allowed, except
/// `Aborted` from `IntentRecorded` or `Staged` before a decision commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettlementState {
    IntentRecorded,
    Staged,
    DecisionCommitted,
    FilePublished,
    Settled,
    Aborted,
}

impl SettlementState {
    pub fn as_str(&self) -> &'static str {
        match self {
            SettlementState::IntentRecorded => "intent_recorded",
            SettlementState::Staged => "staged",
            SettlementState::DecisionCommitted => "decision_committed",
            SettlementState::FilePublished => "file_published",
            SettlementState::Settled => "settled",
            SettlementState::Aborted => "aborted",
        }
    }

    pub fn from_db(state: &str) -> Option<Self> {
        match state {
            "intent_recorded" => Some(SettlementState::IntentRecorded),
            "staged" => Some(SettlementState::Staged),
            "decision_committed" => Some(SettlementState::DecisionCommitted),
            "file_published" => Some(SettlementState::FilePublished),
            "settled" => Some(SettlementState::Settled),
            "aborted" => Some(SettlementState::Aborted),
            _ => None,
        }
    }
}

/// Test-only crash injection points. Production coordinators leave this unset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailPoint {
    AfterIntent,
    DuringStagingWrite,
    AfterStaging,
    AfterDecisionCommit,
    AfterRename,
    BeforeActivation,
    DuringIndexSync,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewMemoryFields {
    pub workspace_id: String,
    pub project_id: Option<String>,
    pub scope: Scope,
    pub title: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub feature_ids: Vec<String>,
    pub importance: String,
    pub confidence: f64,
    pub origin: String,
    pub provenance_source_session_ref: Option<String>,
    pub provenance_source_refs: Vec<String>,
    pub relationships: Vec<Relationship>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SettleApproval {
    pub idempotency_key: String,
    pub proposal_id: String,
    pub expected_version: i64,
    pub expected_content_hash: String,
    pub decision: VerifiedDecision,
    pub new_memory: NewMemoryFields,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SettleReject {
    pub idempotency_key: String,
    pub proposal_id: String,
    pub expected_version: i64,
    pub expected_content_hash: String,
    pub decision: VerifiedDecision,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SettleOutcome {
    pub memory_id: Option<String>,
    pub proposal_id: String,
    /// `settled`, `rejected`, or `aborted`.
    pub status: String,
    /// `pending`, `done`, or `failed` when a memory was settled.
    pub index_state: Option<String>,
}

pub type SettlementOutcome = SettleOutcome;

#[derive(Debug, Clone)]
struct AdvanceContext {
    record: MemoryRecord,
    decision: VerifiedDecision,
}

/// Why a memory is not eligible to be sent to the index sink.
///
/// Reasons are static or identifier-free so a job record never carries memory
/// bodies, credentials or secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IndexIneligibility {
    MissingRegistry,
    RegistryNotActive(String),
    UnsupportedLifecycle(String),
    RegistryContentHashMismatch,
    BindingMismatch,
    MissingSettlement,
    AmbiguousSettlement,
    UnresolvedSettlement(String),
    CanonicalUnreadable,
    StoreUnavailable,
}

impl IndexIneligibility {
    pub(crate) fn reason(&self) -> String {
        match self {
            Self::MissingRegistry => "index ineligible: registry row missing".to_owned(),
            Self::RegistryNotActive(state) => {
                format!("index ineligible: registry state {state:?}")
            }
            Self::UnsupportedLifecycle(lifecycle) => {
                format!("index ineligible: lifecycle {lifecycle:?}")
            }
            Self::RegistryContentHashMismatch => {
                "index ineligible: registry content hash mismatch".to_owned()
            }
            Self::BindingMismatch => {
                "index ineligible: memory identity or scope binding mismatch".to_owned()
            }
            Self::MissingSettlement => "index ineligible: settlement operation missing".to_owned(),
            Self::AmbiguousSettlement => {
                "index ineligible: multiple settlement operations".to_owned()
            }
            Self::UnresolvedSettlement(state) => {
                format!("index ineligible: settlement state {state:?}")
            }
            Self::CanonicalUnreadable => "index ineligible: canonical memory unreadable".to_owned(),
            Self::StoreUnavailable => "index ineligible: operational store unavailable".to_owned(),
        }
    }
}

/// Plain decision fields used by authorization-sensitive validation.
///
/// This is not a capability. It exists so settlement branches can be
/// validated and tested without constructing or forging a trusted
/// [`VerifiedDecision`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecisionFacts {
    pub(crate) proposal_id: String,
    pub(crate) version: i64,
    pub(crate) content_hash: String,
    pub(crate) idempotency_key: String,
    pub(crate) principal_id: String,
    pub(crate) presentation_id: String,
    pub(crate) challenge_id: String,
    pub(crate) audience: String,
    pub(crate) action: DecisionActionKind,
}

impl DecisionFacts {
    pub(crate) fn from_verified(decision: &VerifiedDecision) -> Self {
        Self {
            proposal_id: decision.proposal_id().as_str().to_owned(),
            version: decision.version().get() as i64,
            content_hash: decision.content_hash().as_str().to_owned(),
            idempotency_key: decision.idempotency_key().as_str().to_owned(),
            principal_id: decision.principal_id().as_str().to_owned(),
            presentation_id: decision.presentation_id().as_str().to_owned(),
            challenge_id: decision.challenge_id().as_str().to_owned(),
            audience: decision.audience().to_owned(),
            action: decision.action_kind(),
        }
    }
}

/// The exact action an entry point requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequiredAction {
    Approve,
    Reject,
}

impl RequiredAction {
    fn accepts(self, action: DecisionActionKind) -> bool {
        matches!(
            (self, action),
            (Self::Approve, DecisionActionKind::Approve)
                | (Self::Reject, DecisionActionKind::Reject)
        )
    }

    fn label(self) -> &'static str {
        match self {
            Self::Approve => "approval",
            Self::Reject => "rejection",
        }
    }
}

/// Cross-media settlement coordinator.
///
/// A proposal approval spans Markdown files and SQLite, which cannot commit
/// atomically together. This coordinator makes the split observable and
/// recoverable: an intent row is recorded first, the file is staged, the
/// decision commits in SQLite, the file is published by rename, and only
/// then is the memory activated for reads, in that order. `recover` drives
/// every open operation to a safe end state and is idempotent.
pub struct Coordinator {
    repo: MarkdownRepository,
    store: OperationalStore,
    index: Arc<dyn IndexSink>,
    expected_audience: String,
    fail_point: Option<FailPoint>,
}

impl Coordinator {
    /// Open a coordinator with the default expected audience.
    /// Does not auto-recover; call [`Coordinator::recover`] explicitly.
    pub fn new(
        repo_root: impl AsRef<Path>,
        store_path: impl AsRef<Path>,
        index: Arc<dyn IndexSink>,
    ) -> Result<Self, StorageError> {
        Self::new_with_audience(repo_root, store_path, index, DEFAULT_AUDIENCE)
    }

    fn new_with_audience(
        repo_root: impl AsRef<Path>,
        store_path: impl AsRef<Path>,
        index: Arc<dyn IndexSink>,
        expected_audience: impl Into<String>,
    ) -> Result<Self, StorageError> {
        let repo = MarkdownRepository::new(repo_root.as_ref());
        repo.ensure_layout()?;
        let mut store = OperationalStore::open(store_path.as_ref())?;
        store.migrate()?;
        Ok(Self {
            repo,
            store,
            index,
            expected_audience: expected_audience.into(),
            fail_point: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn with_fail_point(mut self, fail_point: FailPoint) -> Self {
        self.fail_point = Some(fail_point);
        self
    }

    #[cfg(test)]
    pub(crate) fn set_fail_point(&mut self, fail_point: Option<FailPoint>) {
        self.fail_point = fail_point;
    }

    /// Read access to the operational store. Every mutation method on the
    /// store is crate-private, so this handle cannot write.
    pub fn store(&self) -> &OperationalStore {
        &self.store
    }

    /// Read access to the Markdown repository. Direct mutation methods are
    /// crate-private, so this handle cannot publish canonical files.
    pub fn repo(&self) -> &MarkdownRepository {
        &self.repo
    }

    fn check_fail(&self, point: FailPoint) -> Result<(), StorageError> {
        if self.fail_point == Some(point) {
            Err(StorageError::Injected(point))
        } else {
            Ok(())
        }
    }

    /// Drive every open settlement operation to a safe end state.
    pub fn recover(&mut self) -> Result<Vec<SettleOutcome>, StorageError> {
        let open = self.store.list_open_ops()?;
        let mut outcomes = Vec::new();
        for op in open {
            outcomes.push(self.advance_op(&op.op_id, None)?);
        }
        Ok(outcomes)
    }

    /// Read a memory only when the registry marks it `active` and the
    /// canonical file validates. Anything else is `Ok(None)`, never a
    /// partially settled memory.
    pub fn readable_memory(
        &self,
        workspace_id: &str,
        project_id: Option<&str>,
        memory_id: &str,
    ) -> Result<Option<MemoryRecord>, StorageError> {
        let row = match self.store.get_registry(memory_id)? {
            Some(r) => r,
            None => return Ok(None),
        };
        if row.state != "active"
            || row.workspace_id != workspace_id
            || row.project_id.as_deref() != project_id
        {
            return Ok(None);
        }
        Ok(Some(self.repo.read(workspace_id, project_id, memory_id)?))
    }

    pub fn settle_approval(
        &mut self,
        input: SettleApproval,
    ) -> Result<SettleOutcome, StorageError> {
        let facts = DecisionFacts::from_verified(&input.decision);
        self.validate_settlement_input(
            &facts,
            &input.proposal_id,
            input.expected_version,
            &input.expected_content_hash,
            &input.idempotency_key,
            RequiredAction::Approve,
        )?;
        // (a) Idempotency: an existing op for this key resumes, never forks,
        // and only with the same authorized decision context.
        if let Some(op) = self.store.get_op_by_idempotency(&input.idempotency_key)? {
            if op.proposal_id != input.proposal_id {
                return Err(StorageError::SettlementConflict(format!(
                    "idempotency key {} already used for proposal {}",
                    input.idempotency_key, op.proposal_id
                )));
            }
            self.validate_decision_against_op(&facts, &op)?;
            let memory_id = op.memory_id.clone();
            let ctx = self.build_context(&input, &memory_id)?;
            self.validate_context_against_op(&ctx.record, &op)?;
            return self.advance_op(&op.op_id.clone(), Some(ctx));
        }

        // (b) Validation, all before any intent row is written.
        let proposal = self
            .store
            .get_proposal(&input.proposal_id)?
            .ok_or_else(|| StorageError::NotFound(input.proposal_id.clone()))?;
        if proposal.status != "pending" {
            return Err(StorageError::ProposalConflict(format!(
                "proposal {} is not pending (status {})",
                proposal.proposal_id, proposal.status
            )));
        }
        if proposal.proposal_version != input.expected_version {
            return Err(StorageError::ProposalConflict(format!(
                "stale proposal version: expected {}, actual {}",
                input.expected_version, proposal.proposal_version
            )));
        }
        if proposal.content_hash != input.expected_content_hash {
            return Err(StorageError::HashMismatch(format!(
                "proposal hash {} does not match expected {}",
                proposal.content_hash, input.expected_content_hash
            )));
        }
        validate_id(&input.new_memory.workspace_id)?;
        if let Some(p) = &input.new_memory.project_id {
            validate_id(p)?;
        }
        if proposal.workspace_id != input.new_memory.workspace_id
            || proposal.project_id != input.new_memory.project_id
        {
            return Err(StorageError::SettlementConflict(
                "proposal workspace/project do not match the new memory".to_owned(),
            ));
        }
        if input.decision.principal_id().as_str() == proposal.proposer_principal.as_str() {
            return Err(StorageError::SettlementConflict(
                "self-approval is forbidden".to_owned(),
            ));
        }
        let computed = crate::model::canonical_content_hash(
            &input.new_memory.title,
            &input.new_memory.summary,
            &input.content,
            input.new_memory.scope.as_str(),
            input.new_memory.project_id.as_deref(),
            &input.new_memory.workspace_id,
        );
        if computed != proposal.content_hash || computed != input.expected_content_hash {
            return Err(StorageError::HashMismatch(format!(
                "computed {computed}, proposal {}, expected {}",
                proposal.content_hash, input.expected_content_hash
            )));
        }

        // (c) Record intent before any file or decision write.
        let memory_id = crate::ids::new_memory_id();
        let ctx = self.build_context(&input, &memory_id)?;
        let op_id = new_uuid7();
        let now = now_rfc3339();
        let template = self.op_template(&input, &ctx, &op_id, &now);
        self.store.insert_op(&template)?;
        self.check_fail(FailPoint::AfterIntent)?;
        self.advance_op(&op_id, Some(ctx))
    }

    pub fn settle_reject(&mut self, input: SettleReject) -> Result<SettleOutcome, StorageError> {
        let facts = DecisionFacts::from_verified(&input.decision);
        self.validate_settlement_input(
            &facts,
            &input.proposal_id,
            input.expected_version,
            &input.expected_content_hash,
            &input.idempotency_key,
            RequiredAction::Reject,
        )?;
        let decision_key = facts.idempotency_key.clone();
        if let Some(existing) = self.store.get_decision_by_idempotency(&decision_key)? {
            if existing.proposal_id != input.proposal_id
                || existing.principal_id != input.decision.principal_id().as_str()
                || existing.presentation_id != input.decision.presentation_id().as_str()
                || existing.challenge_id != input.decision.challenge_id().as_str()
                || existing.audience != input.decision.audience()
                || existing.proposal_version != input.expected_version
                || existing.content_hash != input.expected_content_hash
                || existing.action != "reject"
            {
                return Err(StorageError::SettlementConflict(
                    "idempotency key already used with a different authorization context"
                        .to_owned(),
                ));
            }
            return Ok(SettleOutcome {
                memory_id: None,
                proposal_id: input.proposal_id,
                status: "rejected".to_owned(),
                index_state: None,
            });
        }
        let proposal = self
            .store
            .get_proposal(&input.proposal_id)?
            .ok_or_else(|| StorageError::NotFound(input.proposal_id.clone()))?;
        if proposal.status != "pending" {
            return Err(StorageError::ProposalConflict(format!(
                "proposal {} is not pending (status {})",
                proposal.proposal_id, proposal.status
            )));
        }
        if proposal.proposal_version != input.expected_version {
            return Err(StorageError::ProposalConflict(format!(
                "stale proposal version: expected {}, actual {}",
                input.expected_version, proposal.proposal_version
            )));
        }
        if proposal.content_hash != input.expected_content_hash {
            return Err(StorageError::HashMismatch(format!(
                "proposal hash {} does not match expected {}",
                proposal.content_hash, input.expected_content_hash
            )));
        }
        if input.decision.principal_id().as_str() == proposal.proposer_principal.as_str() {
            return Err(StorageError::SettlementConflict(
                "self-approval is forbidden".to_owned(),
            ));
        }
        let now = now_rfc3339();
        let decision = NewDecision {
            decision_id: new_uuid7(),
            proposal_id: input.proposal_id.clone(),
            idempotency_key: decision_key.clone(),
            action: "reject".to_owned(),
            principal_id: input.decision.principal_id().as_str().to_owned(),
            presentation_id: input.decision.presentation_id().as_str().to_owned(),
            challenge_id: input.decision.challenge_id().as_str().to_owned(),
            audience: input.decision.audience().to_owned(),
            proposal_version: proposal.proposal_version,
            content_hash: proposal.content_hash.clone(),
            resulting_memory_id: None,
            decided_at: now.clone(),
        };
        let audit = NewAudit {
            audit_id: new_uuid7(),
            occurred_at: now.clone(),
            event_type: "decision.rejected".to_owned(),
            request_id: decision_key.clone(),
            user_id: input.decision.principal_id().as_str().to_owned(),
            integration_id: Some(proposal.proposer_integration_id.clone()),
            workspace_id: proposal.workspace_id.clone(),
            proposal_id: Some(input.proposal_id.clone()),
            principal_id: Some(input.decision.principal_id().as_str().to_owned()),
            result: "success".to_owned(),
            details: None,
        };
        self.store.commit_rejection(&decision, &audit)?;
        Ok(SettleOutcome {
            memory_id: None,
            proposal_id: input.proposal_id,
            status: "rejected".to_owned(),
            index_state: None,
        })
    }

    /// Retry pending and failed index jobs. Failures here never fail
    /// canonical reads; they are recorded on the job.
    ///
    /// Every job passes the same eligibility function as immediate indexing.
    /// A job that is not eligible is never sent to the sink and never marked
    /// done.
    pub fn sync_index_jobs(&mut self) -> Result<usize, StorageError> {
        let jobs = self.store.pending_index_jobs(100)?;
        let mut attempted = 0usize;
        for job in jobs {
            attempted += 1;
            self.sync_one_index_job(&job)?;
        }
        Ok(attempted)
    }

    fn sync_one_index_job(&mut self, job: &IndexJobRow) -> Result<(), StorageError> {
        let now = now_rfc3339();
        match self.eligible_record_for_indexing(&job.memory_id, &job.content_hash) {
            Ok(record) => match self.index.index_memory(&record) {
                Ok(()) => self.store.mark_index_done(&job.job_id, &now)?,
                Err(_) => self.store.mark_index_failed(
                    &job.job_id,
                    "index sink execution failed",
                    &now,
                )?,
            },
            Err(reason) => {
                self.store
                    .mark_index_failed(&job.job_id, &reason.reason(), &now)?;
            }
        }
        Ok(())
    }

    // -- internals ---------------------------------------------------------------

    /// Loads one canonical memory only when it is eligible for indexing.
    ///
    /// This is the single eligibility gate for immediate and retry indexing.
    /// It establishes registry activation, lifecycle, exact memory identity,
    /// workspace, project and scope bindings, the associated settlement, and
    /// agreement between the job's expected hash, the registry hash and the
    /// recomputed canonical hash. The returned record is the exact validated
    /// record that may be passed to the sink.
    pub(crate) fn eligible_record_for_indexing(
        &self,
        memory_id: &str,
        expected_content_hash: &str,
    ) -> Result<MemoryRecord, IndexIneligibility> {
        let registry = self
            .store
            .get_registry(memory_id)
            .map_err(|_| IndexIneligibility::StoreUnavailable)?
            .ok_or(IndexIneligibility::MissingRegistry)?;
        if registry.memory_id != memory_id {
            return Err(IndexIneligibility::BindingMismatch);
        }
        if registry.state != "active" {
            return Err(IndexIneligibility::RegistryNotActive(registry.state));
        }
        if registry.lifecycle != "active" {
            return Err(IndexIneligibility::UnsupportedLifecycle(registry.lifecycle));
        }
        if registry.content_hash != expected_content_hash {
            return Err(IndexIneligibility::RegistryContentHashMismatch);
        }

        let ops = self
            .store
            .list_ops_for_memory(memory_id)
            .map_err(|_| IndexIneligibility::StoreUnavailable)?;
        let op = match ops.len() {
            0 => return Err(IndexIneligibility::MissingSettlement),
            1 => &ops[0],
            _ => return Err(IndexIneligibility::AmbiguousSettlement),
        };
        if op.memory_id != memory_id || op.content_hash != expected_content_hash {
            return Err(IndexIneligibility::BindingMismatch);
        }
        if let Some(proposal_id) = &registry.proposal_id {
            if op.proposal_id != *proposal_id {
                return Err(IndexIneligibility::BindingMismatch);
            }
        }
        if op.state != "settled" {
            return Err(IndexIneligibility::UnresolvedSettlement(op.state.clone()));
        }
        let decision_key = op.decision_idempotency_key.as_deref().ok_or_else(|| {
            IndexIneligibility::UnresolvedSettlement("no decision key".to_owned())
        })?;
        let decision = self
            .store
            .get_decision_by_idempotency(decision_key)
            .map_err(|_| IndexIneligibility::StoreUnavailable)?
            .ok_or_else(|| {
                IndexIneligibility::UnresolvedSettlement("committed decision missing".to_owned())
            })?;
        if decision.proposal_id != op.proposal_id
            || decision.content_hash != expected_content_hash
            || decision.resulting_memory_id.as_deref() != Some(memory_id)
        {
            return Err(IndexIneligibility::BindingMismatch);
        }

        let record = self
            .repo
            .read(
                &registry.workspace_id,
                registry.project_id.as_deref(),
                memory_id,
            )
            .map_err(|_| IndexIneligibility::CanonicalUnreadable)?;
        if record.frontmatter.memory_id != memory_id
            || record.frontmatter.workspace_id != registry.workspace_id
            || record.frontmatter.project_id != registry.project_id
            || record.frontmatter.scope.as_str() != registry.scope
        {
            return Err(IndexIneligibility::BindingMismatch);
        }
        if record.frontmatter.lifecycle != Lifecycle::Active {
            return Err(IndexIneligibility::UnsupportedLifecycle(format!(
                "{:?}",
                record.frontmatter.lifecycle
            )));
        }
        let computed = computed_hash(&record);
        if computed != expected_content_hash
            || record.frontmatter.content_hash != expected_content_hash
        {
            return Err(IndexIneligibility::BindingMismatch);
        }
        Ok(record)
    }

    /// Validates every binding that is available before any branch can
    /// return success, resume an operation or mutate state.
    pub(crate) fn validate_settlement_input(
        &self,
        facts: &DecisionFacts,
        proposal_id: &str,
        expected_version: i64,
        expected_content_hash: &str,
        idempotency_key: &str,
        required: RequiredAction,
    ) -> Result<(), StorageError> {
        if !required.accepts(facts.action) {
            return Err(settlement_conflict(format!(
                "{} settlement requires a matching {} decision, got {:?}",
                required.label(),
                required.label(),
                facts.action
            )));
        }
        if facts.proposal_id != proposal_id {
            return Err(settlement_conflict(
                "decision proposal does not match the settlement request",
            ));
        }
        if facts.version != expected_version {
            return Err(settlement_conflict(
                "decision version does not match the settlement request",
            ));
        }
        if facts.content_hash != expected_content_hash {
            return Err(settlement_conflict(
                "decision content hash does not match the settlement request",
            ));
        }
        if facts.idempotency_key != idempotency_key {
            return Err(settlement_conflict(
                "decision idempotency key does not match the settlement request",
            ));
        }
        if facts.audience != self.expected_audience {
            return Err(settlement_conflict(format!(
                "decision audience {:?} does not match expected {:?}",
                facts.audience, self.expected_audience
            )));
        }
        if facts.principal_id.is_empty()
            || facts.presentation_id.is_empty()
            || facts.challenge_id.is_empty()
        {
            return Err(settlement_conflict(
                "decision is missing principal, presentation, or challenge",
            ));
        }
        Ok(())
    }

    fn build_context(
        &self,
        input: &SettleApproval,
        memory_id: &str,
    ) -> Result<AdvanceContext, StorageError> {
        validate_id(memory_id)?;
        let now = now_rfc3339();
        let mut record = MemoryRecord {
            frontmatter: Frontmatter {
                schema_version: SCHEMA_VERSION,
                memory_id: memory_id.to_owned(),
                workspace_id: input.new_memory.workspace_id.clone(),
                project_id: input.new_memory.project_id.clone(),
                scope: input.new_memory.scope,
                lifecycle: Lifecycle::Active,
                title: input.new_memory.title.clone(),
                summary: input.new_memory.summary.clone(),
                tags: input.new_memory.tags.clone(),
                feature_ids: input.new_memory.feature_ids.clone(),
                importance: input.new_memory.importance.clone(),
                confidence: input.new_memory.confidence,
                origin: input.new_memory.origin.clone(),
                created_at: now.clone(),
                updated_at: now.clone(),
                revision: 1,
                previous_hash: None,
                content_hash: String::new(),
                hash_algorithm: HASH_ALGORITHM.to_owned(),
                provenance: Provenance {
                    proposal_id: input.proposal_id.clone(),
                    decided_by: input.decision.principal_id().as_str().to_owned(),
                    decided_at: now,
                    source_session_ref: input.new_memory.provenance_source_session_ref.clone(),
                    source_refs: input.new_memory.provenance_source_refs.clone(),
                },
                relationships: input.new_memory.relationships.clone(),
                embedding_ref: None,
            },
            content: input.content.clone(),
        };
        compute_and_set_hash(&mut record);
        Ok(AdvanceContext {
            record,
            decision: input.decision.clone(),
        })
    }

    fn op_template(
        &self,
        input: &SettleApproval,
        ctx: &AdvanceContext,
        op_id: &str,
        now: &str,
    ) -> NewSettlementOp {
        let canonical = self
            .repo
            .path_for(
                &ctx.record.frontmatter.workspace_id,
                ctx.record.frontmatter.project_id.as_deref(),
                &ctx.record.frontmatter.memory_id,
            )
            .unwrap_or_default();
        let staging = staging_path_for(&canonical, &ctx.record.frontmatter.memory_id);
        NewSettlementOp {
            op_id: op_id.to_owned(),
            idempotency_key: input.idempotency_key.clone(),
            proposal_id: input.proposal_id.clone(),
            memory_id: ctx.record.frontmatter.memory_id.clone(),
            staging_ref: Some(staging.to_string_lossy().into_owned()),
            canonical_ref: Some(canonical.to_string_lossy().into_owned()),
            content_hash: ctx.record.frontmatter.content_hash.clone(),
            created_at: now.to_owned(),
            decision_principal_id: Some(ctx.decision.principal_id().as_str().to_owned()),
            presentation_id: Some(ctx.decision.presentation_id().as_str().to_owned()),
            challenge_id: Some(ctx.decision.challenge_id().as_str().to_owned()),
            audience: Some(ctx.decision.audience().to_owned()),
            decision_idempotency_key: Some(if ctx.decision.idempotency_key().as_str().is_empty() {
                input.idempotency_key.clone()
            } else {
                ctx.decision.idempotency_key().as_str().to_owned()
            }),
        }
    }

    fn load_op(&self, op_id: &str) -> Result<SettlementOpRow, StorageError> {
        self.store
            .get_op(op_id)?
            .ok_or_else(|| StorageError::NotFound(op_id.to_owned()))
    }

    fn resolve_ref(&self, stored: &str) -> PathBuf {
        let path = PathBuf::from(stored);
        if path.is_absolute() {
            path
        } else {
            self.repo.root().join(path)
        }
    }

    fn load_record_at(
        &self,
        op: &SettlementOpRow,
        path: &Path,
        what: &str,
    ) -> Result<MemoryRecord, StorageError> {
        let record = self.repo.parse_file(path).map_err(|e| {
            StorageError::SettlementConflict(format!(
                "{what} for memory {} is unreadable: {e}",
                op.memory_id
            ))
        })?;
        if computed_hash(&record) != op.content_hash {
            return Err(StorageError::SettlementConflict(format!(
                "{what} hash for memory {} does not match the settlement op",
                op.memory_id
            )));
        }
        Ok(record)
    }

    /// Rejects a freshly supplied decision that does not describe the
    /// existing settlement operation.
    pub(crate) fn validate_decision_against_op(
        &self,
        facts: &DecisionFacts,
        op: &SettlementOpRow,
    ) -> Result<(), StorageError> {
        let proposal = self
            .store
            .get_proposal(&op.proposal_id)?
            .ok_or_else(|| StorageError::NotFound(op.proposal_id.clone()))?;
        if facts.principal_id == proposal.proposer_principal {
            return Err(settlement_conflict("self-approval is forbidden"));
        }
        if facts.proposal_id != op.proposal_id {
            return Err(settlement_conflict(
                "decision proposal does not match the settlement operation",
            ));
        }
        if facts.version != proposal.proposal_version {
            return Err(settlement_conflict(
                "decision proposal version does not match the stored proposal",
            ));
        }
        if facts.content_hash != op.content_hash || proposal.content_hash != op.content_hash {
            return Err(settlement_conflict(
                "decision content hash does not match the settlement operation",
            ));
        }
        if op.decision_principal_id.as_deref() != Some(facts.principal_id.as_str()) {
            return Err(settlement_conflict(
                "decision principal does not match the settlement operation",
            ));
        }
        if op.presentation_id.as_deref() != Some(facts.presentation_id.as_str()) {
            return Err(settlement_conflict(
                "decision presentation does not match the settlement operation",
            ));
        }
        if op.challenge_id.as_deref() != Some(facts.challenge_id.as_str()) {
            return Err(settlement_conflict(
                "decision challenge does not match the settlement operation",
            ));
        }
        if op.audience.as_deref() != Some(facts.audience.as_str()) {
            return Err(settlement_conflict(
                "decision audience does not match the settlement operation",
            ));
        }
        let decision_key = op
            .decision_idempotency_key
            .as_deref()
            .unwrap_or(&op.idempotency_key);
        if facts.idempotency_key != decision_key {
            return Err(settlement_conflict(
                "decision idempotency key does not match the settlement operation",
            ));
        }
        Ok(())
    }

    /// Rejects a context whose staged content does not belong to the
    /// settlement operation it would resume.
    pub(crate) fn validate_context_against_op(
        &self,
        record: &MemoryRecord,
        op: &SettlementOpRow,
    ) -> Result<(), StorageError> {
        if record.frontmatter.memory_id != op.memory_id {
            return Err(settlement_conflict(
                "staged memory id does not match the settlement operation",
            ));
        }
        if record.frontmatter.content_hash != op.content_hash
            || computed_hash(record) != op.content_hash
        {
            return Err(settlement_conflict(
                "staged content does not match the settlement operation",
            ));
        }
        Ok(())
    }

    /// Cross-checks a committed settlement operation against durable records
    /// that are independent of the operation row.
    ///
    /// This is an integrity observation only. It never grants recovery
    /// authority, and a matching database record is not a trusted capability.
    /// This is not a cryptographic `RecoveryProof` verification. That
    /// verifier belongs to a later approved recovery specification.
    fn verify_committed_bindings(&self, op: &SettlementOpRow) -> Result<(), StorageError> {
        let decision_key = op.decision_idempotency_key.as_deref().ok_or_else(|| {
            settlement_conflict("settlement operation has no committed decision key")
        })?;
        let decision = self
            .store
            .get_decision_by_idempotency(decision_key)?
            .ok_or_else(|| settlement_conflict("committed decision row is missing"))?;
        let proposal = self
            .store
            .get_proposal(&op.proposal_id)?
            .ok_or_else(|| StorageError::NotFound(op.proposal_id.clone()))?;
        if proposal.status != "approved" {
            return Err(settlement_conflict(
                "proposal is not approved for a committed settlement operation",
            ));
        }
        if decision.proposal_id != op.proposal_id {
            return Err(settlement_conflict(
                "committed decision proposal does not match the operation",
            ));
        }
        if decision.proposal_version != proposal.proposal_version {
            return Err(settlement_conflict(
                "committed decision version does not match the proposal",
            ));
        }
        if decision.content_hash != op.content_hash || proposal.content_hash != op.content_hash {
            return Err(settlement_conflict(
                "committed decision content hash does not match the operation",
            ));
        }
        if decision.resulting_memory_id.as_deref() != Some(op.memory_id.as_str()) {
            return Err(settlement_conflict(
                "committed decision memory does not match the operation",
            ));
        }
        if op.decision_principal_id.as_deref() != Some(decision.principal_id.as_str()) {
            return Err(settlement_conflict(
                "committed decision principal does not match the operation",
            ));
        }
        if op.presentation_id.as_deref() != Some(decision.presentation_id.as_str()) {
            return Err(settlement_conflict(
                "committed decision presentation does not match the operation",
            ));
        }
        if op.challenge_id.as_deref() != Some(decision.challenge_id.as_str()) {
            return Err(settlement_conflict(
                "committed decision challenge does not match the operation",
            ));
        }
        if op.audience.as_deref() != Some(decision.audience.as_str()) {
            return Err(settlement_conflict(
                "committed decision audience does not match the operation",
            ));
        }
        Ok(())
    }

    fn advance_op(
        &mut self,
        op_id: &str,
        mut ctx: Option<AdvanceContext>,
    ) -> Result<SettleOutcome, StorageError> {
        // Set only when a genuine trusted decision was validated and
        // committed during this call. It never starts true, so resuming an
        // old committed operation cannot look like fresh authorization.
        let mut authorized_this_call = false;
        for _ in 0..16 {
            let op = self.load_op(op_id)?;
            let state = SettlementState::from_db(&op.state).ok_or_else(|| {
                StorageError::SettlementConflict(format!("unknown settlement state {:?}", op.state))
            })?;
            match state {
                SettlementState::Aborted => {
                    match ctx.take() {
                        None => {
                            return Ok(SettleOutcome {
                                memory_id: Some(op.memory_id.clone()),
                                proposal_id: op.proposal_id.clone(),
                                status: "aborted".to_owned(),
                                index_state: None,
                            })
                        }
                        Some(c) => {
                            // Restart an aborted op in place. One op row per
                            // caller idempotency key converges to one memory.
                            self.delete_staging(&op)?;
                            let now = now_rfc3339();
                            let template = self.op_template_from_ctx(&op, &c, &now);
                            self.store
                                .update_op_decision_fields(&op.op_id, &template, &now)?;
                            self.store.update_op_state(
                                &op.op_id,
                                SettlementState::IntentRecorded,
                                &now,
                            )?;
                            ctx = Some(c);
                        }
                    }
                }
                SettlementState::IntentRecorded => {
                    match ctx.take() {
                        None => {
                            // No decision was ever committed. Abort and clear
                            // any partial staging file; the proposal stays
                            // pending for a genuine retry.
                            self.delete_staging(&op)?;
                            let now = now_rfc3339();
                            self.store.update_op_state(
                                &op.op_id,
                                SettlementState::Aborted,
                                &now,
                            )?;
                            return Ok(SettleOutcome {
                                memory_id: Some(op.memory_id.clone()),
                                proposal_id: op.proposal_id.clone(),
                                status: "aborted".to_owned(),
                                index_state: None,
                            });
                        }
                        Some(c) => {
                            self.do_staging(&op, &c)?;
                            ctx = Some(c);
                        }
                    }
                }
                SettlementState::Staged => {
                    match ctx.take() {
                        Some(c) => {
                            // Fresh trusted authorization is required to finish
                            // a staged operation. The op row alone is never
                            // authority.
                            self.validate_decision_against_op(
                                &DecisionFacts::from_verified(&c.decision),
                                &op,
                            )?;
                            let staging = self.staging_path(&op)?;
                            let staged = self.load_record_at(&op, &staging, "staging file")?;
                            self.validate_context_against_op(&staged, &op)?;
                            self.do_decision_commit(&op, &c)?;
                            authorized_this_call = true;
                        }
                        None => {
                            return Ok(recovery_required_outcome(&op));
                        }
                    }
                }
                SettlementState::DecisionCommitted => {
                    // Structural integrity only. A consistent database is
                    // not trusted recovery authority, so an interrupted
                    // operation cannot be published by recovery.
                    self.verify_committed_bindings(&op)?;
                    if !authorized_this_call {
                        return Ok(recovery_required_outcome(&op));
                    }
                    let staging = self.staging_path(&op)?;
                    let canonical = self.canonical_path(&op)?;
                    let record = if staging.exists() {
                        self.load_record_at(&op, &staging, "staging file")?
                    } else if canonical.exists() {
                        self.load_record_at(&op, &canonical, "canonical file")?
                    } else {
                        return Err(StorageError::SettlementConflict(format!(
                            "decision committed for {} but neither staging nor canonical file exists",
                            op.memory_id
                        )));
                    };
                    self.do_rename(&op, &record)?;
                }
                SettlementState::FilePublished => {
                    // Structural integrity only. Activation and indexing
                    // require trusted recovery authority that does not exist
                    // in this milestone.
                    self.verify_committed_bindings(&op)?;
                    if !authorized_this_call {
                        return Ok(recovery_required_outcome(&op));
                    }
                    let canonical = self.canonical_path(&op)?;
                    let record = self.load_record_at(&op, &canonical, "canonical file")?;
                    self.do_activation(&op)?;
                    let index_state = self.try_index(&op, &record)?;
                    return Ok(SettleOutcome {
                        memory_id: Some(op.memory_id.clone()),
                        proposal_id: op.proposal_id.clone(),
                        status: "settled".to_owned(),
                        index_state: Some(index_state),
                    });
                }
                SettlementState::Settled => {
                    // Report the recorded derived-index state without
                    // performing indexing. Retrying jobs belongs to the
                    // explicit sync_index_jobs path.
                    let index_state =
                        match self.store.get_index_job(&op.memory_id, &op.content_hash)? {
                            Some(job) => job.state,
                            None => "pending".to_owned(),
                        };
                    return Ok(SettleOutcome {
                        memory_id: Some(op.memory_id.clone()),
                        proposal_id: op.proposal_id.clone(),
                        status: "settled".to_owned(),
                        index_state: Some(index_state),
                    });
                }
            }
        }
        Err(StorageError::SettlementConflict(
            "settlement advance did not converge".to_owned(),
        ))
    }

    fn op_template_from_ctx(
        &self,
        op: &SettlementOpRow,
        ctx: &AdvanceContext,
        now: &str,
    ) -> NewSettlementOp {
        let canonical = self
            .repo
            .path_for(
                &ctx.record.frontmatter.workspace_id,
                ctx.record.frontmatter.project_id.as_deref(),
                &ctx.record.frontmatter.memory_id,
            )
            .unwrap_or_else(|_| {
                op.canonical_ref
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_default()
            });
        let staging = staging_path_for(&canonical, &ctx.record.frontmatter.memory_id);
        NewSettlementOp {
            op_id: op.op_id.clone(),
            idempotency_key: op.idempotency_key.clone(),
            proposal_id: op.proposal_id.clone(),
            memory_id: op.memory_id.clone(),
            staging_ref: Some(staging.to_string_lossy().into_owned()),
            canonical_ref: Some(canonical.to_string_lossy().into_owned()),
            content_hash: op.content_hash.clone(),
            created_at: now.to_owned(),
            decision_principal_id: Some(ctx.decision.principal_id().as_str().to_owned()),
            presentation_id: Some(ctx.decision.presentation_id().as_str().to_owned()),
            challenge_id: Some(ctx.decision.challenge_id().as_str().to_owned()),
            audience: Some(ctx.decision.audience().to_owned()),
            decision_idempotency_key: Some(if ctx.decision.idempotency_key().as_str().is_empty() {
                op.idempotency_key.clone()
            } else {
                ctx.decision.idempotency_key().as_str().to_owned()
            }),
        }
    }

    fn staging_path(&self, op: &SettlementOpRow) -> Result<PathBuf, StorageError> {
        op.staging_ref
            .as_deref()
            .map(|s| self.resolve_ref(s))
            .ok_or_else(|| {
                StorageError::SettlementConflict("settlement op has no staging ref".to_owned())
            })
    }

    fn canonical_path(&self, op: &SettlementOpRow) -> Result<PathBuf, StorageError> {
        op.canonical_ref
            .as_deref()
            .map(|s| self.resolve_ref(s))
            .ok_or_else(|| {
                StorageError::SettlementConflict("settlement op has no canonical ref".to_owned())
            })
    }

    fn delete_staging(&self, op: &SettlementOpRow) -> Result<(), StorageError> {
        if let Some(stored) = &op.staging_ref {
            let path = self.resolve_ref(stored);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(StorageError::Io(e)),
            }
        }
        Ok(())
    }

    fn do_staging(
        &mut self,
        op: &SettlementOpRow,
        ctx: &AdvanceContext,
    ) -> Result<(), StorageError> {
        let staging = self.staging_path(op)?;
        let bytes = serialize(&ctx.record)?;
        if self.fail_point == Some(FailPoint::DuringStagingWrite) {
            if let Some(parent) = staging.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let half = bytes.len() / 2;
            std::fs::write(&staging, &bytes[..half])?;
            return Err(StorageError::Injected(FailPoint::DuringStagingWrite));
        }
        atomic_write_path(&staging, &bytes)?;
        let now = now_rfc3339();
        self.store
            .update_op_state(&op.op_id, SettlementState::Staged, &now)?;
        self.check_fail(FailPoint::AfterStaging)?;
        Ok(())
    }

    fn do_decision_commit(
        &mut self,
        op: &SettlementOpRow,
        ctx: &AdvanceContext,
    ) -> Result<(), StorageError> {
        let proposal = self
            .store
            .get_proposal(&op.proposal_id)?
            .ok_or_else(|| StorageError::NotFound(op.proposal_id.clone()))?;
        let now = now_rfc3339();
        let canonical = self.canonical_path(op)?;
        let decision_key = if ctx.decision.idempotency_key().as_str().is_empty() {
            op.idempotency_key.clone()
        } else {
            ctx.decision.idempotency_key().as_str().to_owned()
        };
        let decision = NewDecision {
            decision_id: new_uuid7(),
            proposal_id: op.proposal_id.clone(),
            idempotency_key: decision_key.clone(),
            action: "approve".to_owned(),
            principal_id: ctx.decision.principal_id().as_str().to_owned(),
            presentation_id: ctx.decision.presentation_id().as_str().to_owned(),
            challenge_id: ctx.decision.challenge_id().as_str().to_owned(),
            audience: ctx.decision.audience().to_owned(),
            proposal_version: proposal.proposal_version,
            content_hash: op.content_hash.clone(),
            resulting_memory_id: Some(op.memory_id.clone()),
            decided_at: now.clone(),
        };
        let audit = NewAudit {
            audit_id: new_uuid7(),
            occurred_at: now.clone(),
            event_type: "decision.approved".to_owned(),
            request_id: decision_key,
            user_id: ctx.decision.principal_id().as_str().to_owned(),
            integration_id: Some(proposal.proposer_integration_id.clone()),
            workspace_id: proposal.workspace_id.clone(),
            proposal_id: Some(op.proposal_id.clone()),
            principal_id: Some(ctx.decision.principal_id().as_str().to_owned()),
            result: "success".to_owned(),
            details: Some(op.memory_id.clone()),
        };
        let registry = RegistryUpsert {
            memory_id: op.memory_id.clone(),
            workspace_id: ctx.record.frontmatter.workspace_id.clone(),
            project_id: ctx.record.frontmatter.project_id.clone(),
            scope: ctx.record.frontmatter.scope.as_str().to_owned(),
            lifecycle: "active".to_owned(),
            content_hash: op.content_hash.clone(),
            file_ref: self.repo.relative_ref(&canonical),
            proposal_id: Some(op.proposal_id.clone()),
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        self.store
            .commit_approval_decision(&decision, &audit, &registry, &op.op_id, &now)?;
        self.check_fail(FailPoint::AfterDecisionCommit)?;
        Ok(())
    }

    fn do_rename(
        &mut self,
        op: &SettlementOpRow,
        record: &MemoryRecord,
    ) -> Result<(), StorageError> {
        let staging = self.staging_path(op)?;
        let canonical = self.canonical_path(op)?;
        if canonical.exists() {
            let existing = self.load_record_at(op, &canonical, "canonical file")?;
            if computed_hash(&existing) != computed_hash(record) {
                return Err(StorageError::SettlementConflict(format!(
                    "canonical file for {} exists with a different hash",
                    op.memory_id
                )));
            }
            let _ = std::fs::remove_file(&staging);
        } else {
            if !staging.exists() {
                return Err(StorageError::SettlementConflict(format!(
                    "staging file for {} is missing before publish",
                    op.memory_id
                )));
            }
            if let Some(parent) = canonical.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::rename(&staging, &canonical)?;
            if let Some(parent) = canonical.parent() {
                sync_dir(parent);
            }
        }
        let now = now_rfc3339();
        self.store
            .update_op_state(&op.op_id, SettlementState::FilePublished, &now)?;
        self.check_fail(FailPoint::AfterRename)?;
        Ok(())
    }

    fn do_activation(&mut self, op: &SettlementOpRow) -> Result<(), StorageError> {
        self.check_fail(FailPoint::BeforeActivation)?;
        let now = now_rfc3339();
        self.store.activate_settlement(
            &op.op_id,
            &op.memory_id,
            &new_uuid7(),
            &op.content_hash,
            &now,
        )?;
        Ok(())
    }

    /// Attempt the index sink once for a just-activated settlement.
    ///
    /// Uses the same eligibility gate as retry synchronization. The record
    /// read during activation is compared with the record loaded by the gate,
    /// and only the gate's exact validated record is passed to the sink.
    /// `DuringIndexSync` leaves the job pending and reports `pending` without
    /// failing the already settled memory.
    fn try_index(
        &mut self,
        op: &SettlementOpRow,
        expected_record: &MemoryRecord,
    ) -> Result<String, StorageError> {
        if self.fail_point == Some(FailPoint::DuringIndexSync) {
            return Ok("pending".to_owned());
        }
        let now = now_rfc3339();
        let job = self.store.get_index_job(&op.memory_id, &op.content_hash)?;
        match self.eligible_record_for_indexing(&op.memory_id, &op.content_hash) {
            Ok(record) => {
                if record != *expected_record {
                    if let Some(job) = job {
                        self.store.mark_index_failed(
                            &job.job_id,
                            "index record changed after validation",
                            &now,
                        )?;
                    }
                    return Ok("deferred".to_owned());
                }
                match self.index.index_memory(&record) {
                    Ok(()) => {
                        if let Some(job) = job {
                            self.store.mark_index_done(&job.job_id, &now)?;
                        }
                        Ok("done".to_owned())
                    }
                    Err(_) => {
                        if let Some(job) = job {
                            self.store.mark_index_failed(
                                &job.job_id,
                                "index sink execution failed",
                                &now,
                            )?;
                        }
                        Ok("failed".to_owned())
                    }
                }
            }
            Err(reason) => {
                if let Some(job) = job {
                    self.store
                        .mark_index_failed(&job.job_id, &reason.reason(), &now)?;
                }
                Ok("deferred".to_owned())
            }
        }
    }
}

fn recovery_required_outcome(op: &SettlementOpRow) -> SettleOutcome {
    SettleOutcome {
        memory_id: Some(op.memory_id.clone()),
        proposal_id: op.proposal_id.clone(),
        status: "recovery_required".to_owned(),
        index_state: None,
    }
}

fn settlement_conflict(message: impl Into<String>) -> StorageError {
    StorageError::SettlementConflict(message.into())
}

fn staging_path_for(canonical: &Path, memory_id: &str) -> PathBuf {
    match canonical.parent() {
        Some(parent) => parent.join(".staging").join(format!("{memory_id}.md")),
        None => PathBuf::from(format!(".staging/{memory_id}.md")),
    }
}
