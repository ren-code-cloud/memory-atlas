//! Background embedding worker (MVP-03B, IDX-02/04/05/08).
//!
//! Runs in the async server layer, never on the repository worker.
//! Short principal-authorized service calls claim leases, load verified
//! text and complete jobs; inference and LanceDB writes happen between
//! those calls with no repository lock, session or transaction held.
//! Publication is never blocked on this loop: jobs are durable in the
//! repository ledger, and this worker only drains them.
//!
//! Compiled only with the `vector-index` feature. Without the feature or
//! without AI worker configuration in the environment, no worker runs
//! and scheduling, search and authentication are unaffected (IDX-09).

use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ma_storage::{
    EmbeddingIdentity, IndexJob, IndexJobKind, IndexingCommand, IndexingError, IndexingPrincipal,
    IndexingResponse, PersonalRepositoryService,
};

use crate::ai_client::{ai_worker_config_from_lookup, AiWorkerConfig};
use crate::embedding_client::{EmbeddingClientError, LocalEmbeddingClient};
use crate::vector_index::{VectorIndex, VectorRecord};

/// Local embedding model served by the Python worker through Ollama.
pub const EMBEDDING_MODEL: &str = "nomic-embed-text";
/// Expected vector width for the local model.
pub const EMBEDDING_DIMENSIONS: usize = 768;
/// Model revision tag.
///
/// Choice recorded per MVP-03B: the Python `/healthz` payload exposes only
/// `{"status":"ok"}` and `/v1/embeddings` echoes only the model name, so
/// no finer revision exists to read. The local Ollama deployment is
/// identified by the fixed tag `local`; pulling a different model build
/// changes the space only when this tag (or the model) changes.
pub const EMBEDDING_MODEL_REVISION: &str = "local";
/// Embedding preprocessing version (`plain-v1`: exact text, no rewriting).
pub const PREPROCESSING_VERSION: &str = "plain-v1";
/// Maximum jobs claimed per loop iteration.
pub const CLAIM_BATCH: usize = 2;
/// Lease length requested from the ledger, in seconds.
pub const LEASE_SECONDS: i64 = 300;
/// Poll interval while work is flowing.
const ACTIVE_POLL: Duration = Duration::from_millis(250);
/// Poll interval while idle; bounded so recovery stays automatic.
const IDLE_POLL: Duration = Duration::from_secs(1);

/// The embedding identity this worker indexes under.
pub fn default_identity() -> EmbeddingIdentity {
    EmbeddingIdentity::local_default()
}

/// Inference seam. Production uses [`LocalEmbeddingClient`]; tests use a
/// recording fake so eligibility can be proven without a live worker:
/// ineligible documents must never reach this call (IDX-06).
pub trait Embedder: Send + Sync {
    fn embed<'a>(
        &'a self,
        inputs: &'a [String],
    ) -> Pin<Box<dyn Future<Output = Result<Vec<Vec<f32>>, EmbeddingClientError>> + Send + 'a>>;
}

impl Embedder for LocalEmbeddingClient {
    fn embed<'a>(
        &'a self,
        inputs: &'a [String],
    ) -> Pin<Box<dyn Future<Output = Result<Vec<Vec<f32>>, EmbeddingClientError>> + Send + 'a>>
    {
        Box::pin(async move {
            let response = self.embed(inputs).await?;
            Ok(response.vectors)
        })
    }
}

/// Worker configuration resolved from the environment. `None` means no
/// AI worker is configured and no background indexing runs (IDX-09).
pub struct IndexingWorkerConfig {
    pub ai: AiWorkerConfig,
    pub identity: EmbeddingIdentity,
}

/// Resolves worker configuration from an injectable lookup function:
/// `MVP03A_AI_BASE_URL` (live-test convention) or `AI_BASE_URL` (production
/// convention). Absent both, returns `None`.
pub fn worker_config_from_lookup(
    get: impl Fn(&str) -> Option<String>,
) -> Option<IndexingWorkerConfig> {
    let live_base = get("MVP03A_AI_BASE_URL")
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let ai = match live_base {
        Some(base) => AiWorkerConfig::new(
            base,
            Duration::from_secs(120),
            get("AI_INTERNAL_TOKEN")
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty()),
        ),
        None => {
            if get("AI_BASE_URL").is_none_or(|v| v.trim().is_empty()) {
                return None;
            }
            ai_worker_config_from_lookup(&get).ok()?
        }
    };
    Some(IndexingWorkerConfig {
        ai,
        identity: default_identity(),
    })
}

/// Resolves worker configuration when AI worker settings are present in
/// the environment: `MVP03A_AI_BASE_URL` (live-test convention) or
/// `AI_BASE_URL` (production convention). Absent both, returns `None`.
pub fn worker_config_from_env() -> Option<IndexingWorkerConfig> {
    worker_config_from_lookup(|key| std::env::var(key).ok())
}

/// Maps a sanitized client failure onto the ledger error-code allowlist.
fn error_code(error: &EmbeddingClientError) -> &'static str {
    match error {
        EmbeddingClientError::Unavailable => "unavailable",
        EmbeddingClientError::Timeout => "timeout",
        EmbeddingClientError::MalformedResponse => "invalid_response",
        EmbeddingClientError::DimensionsMismatch => "dimensions_mismatch",
        EmbeddingClientError::InvalidInput => "invalid_input",
        EmbeddingClientError::InvalidConfiguration => "invalid_configuration",
    }
}

/// L2 normalization matching the identity's `l2:0.000000000001` setting.
/// Shared with the semantic-read path so query vectors are normalized
/// exactly like the vectors the indexer stored (MVP-03C).
pub(crate) fn normalize(vector: &[f32]) -> Vec<f32> {
    let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    let denominator = norm.max(1e-12);
    vector.iter().map(|value| value / denominator).collect()
}

async fn wait_for_work(service: &PersonalRepositoryService, stop: &AtomicBool, duration: Duration) {
    if stop.load(Ordering::SeqCst) {
        return;
    }
    let notifier = service.indexing_notifier();
    let mut remaining = duration;
    while remaining > Duration::ZERO && !stop.load(Ordering::SeqCst) {
        let step = remaining.min(Duration::from_millis(50));
        tokio::select! {
            biased;
            _ = notifier.notified() => return,
            _ = tokio::time::sleep(step) => {
                remaining = remaining.saturating_sub(step);
            }
        }
    }
}

/// Startup reconciliation for one repository principal (IDX-07, R1-03).
///
/// Reconciles canonical heads into the ledger, then compares the stored vector
/// ids with those the ledger expects for ready active heads. Comparing counts
/// is not enough: one orphan plus one missing row looks healthy. On any
/// difference the derived space is swept and `RebuildMissing` resets active
/// head revisions only, never historical ones.
async fn reconcile_startup(
    service: &PersonalRepositoryService,
    index: &VectorIndex,
    identity: &EmbeddingIdentity,
    principal: &IndexingPrincipal,
) -> Result<(), IndexingError> {
    let space = identity.space_key();
    service
        .indexing(
            principal,
            IndexingCommand::Reconcile {
                identity: identity.clone(),
            },
        )
        .await?;
    let mut expected = match service
        .indexing(
            principal,
            IndexingCommand::ReadyVectorIds {
                space_key: space.clone(),
            },
        )
        .await?
    {
        IndexingResponse::ReadyVectorIds(ids) => ids,
        _ => return Err(IndexingError::Unavailable),
    };
    let mut stored = index
        .vector_ids(principal.namespace(), &space)
        .await
        .map_err(|_| IndexingError::Unavailable)?;
    expected.sort_unstable();
    stored.sort_unstable();
    if stored != expected {
        if !stored.is_empty() {
            index
                .clear(principal.namespace(), &space)
                .await
                .map_err(|_| IndexingError::Unavailable)?;
        }
        service
            .indexing(
                principal,
                IndexingCommand::RebuildMissing {
                    identity: identity.clone(),
                },
            )
            .await?;
    }
    Ok(())
}

/// Outcome of processing one claimed batch for one principal.
enum BatchOutcome {
    /// Work may remain; poll again soon.
    Active,
    /// Ledger is idle for this principal.
    Idle,
    /// Principal is stale or revoked; refresh and reconcile again.
    Refresh,
}

/// Deterministic test helper: runs startup reconciliation and drains every
/// claimable batch for all known principals until idle.
#[cfg(test)]
pub(crate) async fn drain_once_for_test<E: Embedder>(
    service: &Arc<PersonalRepositoryService>,
    embedder: &E,
    index: &VectorIndex,
    identity: &EmbeddingIdentity,
) -> usize {
    let mut rounds = 0usize;
    for principal in service.known_indexing_principals() {
        let _ = reconcile_startup(service, index, identity, &principal).await;
        loop {
            match process_principal(service, embedder, index, identity, &principal).await {
                BatchOutcome::Active => rounds += 1,
                BatchOutcome::Idle => break,
                BatchOutcome::Refresh => {
                    let _ = service.refresh_indexing_principal(&principal).await;
                    break;
                }
            }
        }
    }
    rounds
}

/// The background loop. Runs until `stop` is set; in-flight batches
/// finish their current service call, then the loop exits without
/// claiming again (IDX-08 graceful drain). Unfinished leases expire in
/// the ledger and are reclaimed by a later run.
pub async fn run_indexing_loop<E: Embedder>(
    service: Arc<PersonalRepositoryService>,
    embedder: E,
    index: VectorIndex,
    identity: EmbeddingIdentity,
    stop: Arc<AtomicBool>,
) {
    let space = identity.space_key();
    let mut reconciled: HashSet<(String, i64, String)> = HashSet::new();
    while !stop.load(Ordering::SeqCst) {
        let principals = service.known_indexing_principals();
        if principals.is_empty() {
            wait_for_work(&service, &stop, IDLE_POLL).await;
            continue;
        }
        let mut any_active = false;
        for principal in principals {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let key = (
                principal.repository_id().to_owned(),
                principal.generation(),
                space.clone(),
            );
            if !reconciled.contains(&key) {
                match reconcile_startup(&service, &index, &identity, &principal).await {
                    Ok(()) => {
                        reconciled.insert(key.clone());
                    }
                    Err(IndexingError::StaleGeneration | IndexingError::Revoked) => {
                        let _ = service.refresh_indexing_principal(&principal).await;
                        continue;
                    }
                    Err(_) => {
                        // Entry not open yet or transient: retry next poll.
                        wait_for_work(&service, &stop, ACTIVE_POLL).await;
                        continue;
                    }
                }
            }
            match process_principal(&service, &embedder, &index, &identity, &principal).await {
                BatchOutcome::Active => any_active = true,
                BatchOutcome::Idle => {}
                BatchOutcome::Refresh => {
                    reconciled.remove(&key);
                    let _ = service.refresh_indexing_principal(&principal).await;
                }
            }
        }
        wait_for_work(
            &service,
            &stop,
            if any_active { ACTIVE_POLL } else { IDLE_POLL },
        )
        .await;
    }
}

async fn fail_job(
    service: &PersonalRepositoryService,
    principal: &IndexingPrincipal,
    job: &IndexJob,
    code: &str,
) {
    if let Some(lease) = &job.lease_id {
        let _ = service
            .indexing(
                principal,
                IndexingCommand::Fail {
                    job_key: job.job_key.clone(),
                    lease_id: lease.clone(),
                    error_code: code.to_owned(),
                },
            )
            .await;
    }
}

async fn process_principal<E: Embedder>(
    service: &Arc<PersonalRepositoryService>,
    embedder: &E,
    index: &VectorIndex,
    identity: &EmbeddingIdentity,
    principal: &IndexingPrincipal,
) -> BatchOutcome {
    let space = identity.space_key();
    let claimed = match service
        .indexing(
            principal,
            IndexingCommand::Claim {
                space_key: space.clone(),
                limit: CLAIM_BATCH,
                lease_seconds: LEASE_SECONDS,
            },
        )
        .await
    {
        Ok(IndexingResponse::Claimed(jobs)) => jobs,
        Ok(_) => return BatchOutcome::Idle,
        Err(IndexingError::StaleGeneration | IndexingError::Revoked) => {
            return BatchOutcome::Refresh
        }
        Err(_) => return BatchOutcome::Idle,
    };
    if claimed.is_empty() {
        return BatchOutcome::Idle;
    }

    // Purges never touch inference.
    let mut embeds: Vec<IndexJob> = Vec::new();
    for job in &claimed {
        match job.kind {
            IndexJobKind::Purge => {
                let lease = job.lease_id.clone().unwrap_or_default();
                match index
                    .delete_memory(principal.namespace(), &space, &job.memory)
                    .await
                {
                    Ok(()) => match service
                        .indexing(
                            principal,
                            IndexingCommand::CompletePurge {
                                job_key: job.job_key.clone(),
                                lease_id: lease,
                                space_key: space.clone(),
                            },
                        )
                        .await
                    {
                        Ok(_) => {}
                        Err(IndexingError::StaleGeneration | IndexingError::Revoked) => {
                            return BatchOutcome::Refresh
                        }
                        Err(_) => fail_job(service, principal, job, "stale").await,
                    },
                    Err(_) => fail_job(service, principal, job, "index_unavailable").await,
                }
            }
            IndexJobKind::Embed => embeds.push(job.clone()),
        }
    }
    if embeds.is_empty() {
        return BatchOutcome::Active;
    }

    // Load verified text per job. Eligibility is decided by the service
    // before any text exists here, so ineligible work never reaches the
    // embedder (IDX-06).
    let mut ready: Vec<(IndexJob, String)> = Vec::new();
    for job in &embeds {
        let lease = job.lease_id.clone().unwrap_or_default();
        match service
            .indexing(
                principal,
                IndexingCommand::LoadForEmbed {
                    job_key: job.job_key.clone(),
                    lease_id: lease,
                },
            )
            .await
        {
            Ok(IndexingResponse::Loaded { text }) => ready.push((job.clone(), text)),
            Ok(_) => fail_job(service, principal, job, "internal").await,
            Err(IndexingError::StaleGeneration | IndexingError::Revoked) => {
                return BatchOutcome::Refresh
            }
            Err(IndexingError::Ineligible) => fail_job(service, principal, job, "ineligible").await,
            Err(IndexingError::StaleJob | IndexingError::NotFound) => {
                // Superseded or gone: nothing to do, and no vector exists
                // for this job because upsert has not happened yet.
            }
            Err(IndexingError::Unavailable) => {
                fail_job(service, principal, job, "unavailable").await
            }
            Err(IndexingError::Denied | IndexingError::Invalid) => {
                fail_job(service, principal, job, "internal").await
            }
        }
    }
    if ready.is_empty() {
        return BatchOutcome::Active;
    }

    let texts: Vec<String> = ready.iter().map(|(_, text)| text.clone()).collect();
    let vectors = match embedder.embed(&texts).await {
        Ok(vectors) => vectors,
        Err(error) => {
            let code = error_code(&error);
            for (job, _) in &ready {
                fail_job(service, principal, job, code).await;
            }
            return BatchOutcome::Active;
        }
    };
    if vectors.len() != ready.len() {
        for (job, _) in &ready {
            fail_job(service, principal, job, "invalid_response").await;
        }
        return BatchOutcome::Active;
    }

    let dimensions = identity.dimensions as usize;
    let records: Vec<VectorRecord> = ready
        .iter()
        .zip(vectors.iter())
        .map(|((job, _), vector)| VectorRecord {
            vector_id: job.job_key.clone(),
            memory: job.memory.clone(),
            revision: job.revision,
            content_hash: job.content_hash.clone(),
            vector: normalize(vector),
        })
        .collect();
    if let Err(_) = index
        .upsert(principal.namespace(), &space, dimensions, &records)
        .await
    {
        for (job, _) in &ready {
            fail_job(service, principal, job, "index_unavailable").await;
        }
        return BatchOutcome::Active;
    }

    // Prune strictly older revisions BEFORE marking CompleteEmbed so any
    // cleanup failure retries cleanly and no stale vector survives once the
    // ledger reports Succeeded. `delete_memory_older_than` never touches
    // rows with `revision > job.revision`, so a lagging worker can never
    // remove a newer revision's vector. A superseded job fails CompleteEmbed
    // with `StaleJob` and removes its own just-written `vector_id` (IDX-05).
    for (job, _) in &ready {
        let lease = job.lease_id.clone().unwrap_or_default();
        if let Err(error) = index
            .delete_memory_older_than(
                principal.namespace(),
                &space,
                &job.memory,
                job.revision,
                &job.job_key,
            )
            .await
        {
            eprintln!("indexing_worker: failed to prune older vectors before completion: {error}");
            fail_job(service, principal, job, "index_unavailable").await;
            continue;
        }
        match service
            .indexing(
                principal,
                IndexingCommand::CompleteEmbed {
                    job_key: job.job_key.clone(),
                    lease_id: lease,
                    space_key: space.clone(),
                },
            )
            .await
        {
            Ok(_) => {}
            Err(IndexingError::StaleGeneration | IndexingError::Revoked) => {
                return BatchOutcome::Refresh
            }
            Err(IndexingError::StaleJob) => {
                if let Err(error) = index
                    .delete_vector(principal.namespace(), &space, &job.job_key)
                    .await
                {
                    eprintln!(
                        "indexing_worker: failed to remove stale vector after StaleJob: {error}"
                    );
                }
            }
            Err(_) => fail_job(service, principal, job, "internal").await,
        }
    }
    BatchOutcome::Active
}

/// Builds the production worker handle for the standalone runtime.
/// Returns `None` when no AI worker is configured in the environment.
pub fn start_indexing_worker(
    service: Arc<PersonalRepositoryService>,
    vector_root: PathBuf,
    stop: Arc<AtomicBool>,
) -> Option<tokio::task::JoinHandle<()>> {
    let config = worker_config_from_env()?;
    let client = LocalEmbeddingClient::new(&config.ai, EMBEDDING_DIMENSIONS).ok()?;
    service.configure_indexing_identity(Some(config.identity.clone()));
    let index = VectorIndex::new(vector_root);
    let identity = config.identity;
    Some(tokio::spawn(async move {
        run_indexing_loop(service, client, index, identity, stop).await;
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{initialize_local_deployment, AuthConfig, AuthState, CookieMode};
    use crate::personal_api::{
        execute_context_compile, execute_search, Actor, ContextRequest, PersonalApiState,
        SearchRequest, SemanticDeps,
    };
    use ma_identity::{DeploymentRoot, PasswordAuthority, SessionSecret};
    use ma_storage::personal::{Change, Draft, IndexMaintenance, Request, Response, SearchMode};
    use ma_storage::{new_uuid7, Lifecycle};
    use std::sync::atomic::AtomicU64;
    use std::sync::Mutex;
    use std::time::Instant;

    const PASSWORD: &str = "synthetic worker passphrase";
    const EMAIL: &str = "worker@example.test";

    #[derive(Default)]
    struct FakeEmbedder {
        calls: Arc<Mutex<usize>>,
        fail_with: Option<EmbeddingClientError>,
    }

    impl Embedder for FakeEmbedder {
        fn embed<'a>(
            &'a self,
            inputs: &'a [String],
        ) -> Pin<Box<dyn Future<Output = Result<Vec<Vec<f32>>, EmbeddingClientError>> + Send + 'a>>
        {
            Box::pin(async move {
                *self.calls.lock().unwrap() += 1;
                if let Some(error) = self.fail_with {
                    return Err(error);
                }
                Ok(inputs
                    .iter()
                    .map(|text| {
                        // Deterministic pseudo-vector from the text hash:
                        // same text embeds alike, different text differs.
                        let mut seed = 0u32;
                        for byte in text.bytes() {
                            seed = seed.wrapping_mul(31).wrapping_add(u32::from(byte));
                        }
                        (0..EMBEDDING_DIMENSIONS)
                            .map(|i| ((seed >> (i % 16)) & 0xff) as f32 / 255.0 - 0.5)
                            .collect()
                    })
                    .collect())
            })
        }
    }

    struct Fixture {
        service: Arc<PersonalRepositoryService>,
        authority: Arc<PasswordAuthority>,
        session: SessionSecret,
        identity: EmbeddingIdentity,
        root: PathBuf,
    }

    impl Fixture {
        async fn new_async(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let base = std::env::temp_dir().join("mvp03b-worker-tests");
            std::fs::create_dir_all(&base).expect("create worker test base dir");
            let mut root = None;
            for _ in 0..64 {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_nanos())
                    .unwrap_or(0);
                let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
                let candidate =
                    base.join(format!("{tag}-{}-{nanos:x}-{seq:x}", std::process::id()));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => {
                        root = Some(candidate);
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("create worker fixture dir: {error}"),
                }
            }
            let root = root.expect("could not create unique worker fixture dir after 64 attempts");
            let deployment = DeploymentRoot::for_test_with_audience(&root, "memory-atlas");
            initialize_local_deployment(&deployment, "Worker Test", EMAIL, PASSWORD, None)
                .expect("initialize");
            let authority = Arc::new(PasswordAuthority::open(&deployment).expect("authority"));
            let issued = authority
                .login_async(EMAIL, PASSWORD, None, "memory-atlas")
                .await
                .expect("login");
            let session = issued.secret().clone();
            let service = Arc::new(
                PersonalRepositoryService::new(deployment, authority.clone()).expect("service"),
            );
            service
                .provision_personal_repository(&session)
                .await
                .expect("provision");
            let identity = default_identity();
            service.configure_indexing_identity(Some(identity.clone()));
            Self {
                service,
                authority,
                session,
                identity,
                root,
            }
        }

        async fn publish(&self, change: Change) -> (String, i64) {
            let Response::Prepared(review) = self
                .service
                .memory(&self.session, Request::Prepare(change))
                .await
                .unwrap()
            else {
                panic!("expected Prepared");
            };
            let mut candidate = review.candidate();
            candidate.action = ma_identity::approval_store::Choice::Approve;
            let ma_identity::approval_store::Outcome::Presented(prompt) = self
                .service
                .approval(
                    &self.session,
                    ma_identity::approval_store::Command::Present(candidate),
                )
                .await
                .unwrap()
            else {
                panic!("expected Presented");
            };
            let ma_identity::approval_store::Outcome::Committed(receipt) = self
                .service
                .approval(
                    &self.session,
                    ma_identity::approval_store::Command::Decide {
                        prompt,
                        request: new_uuid7(),
                    },
                )
                .await
                .unwrap()
            else {
                panic!("expected Committed");
            };
            let Response::Saved { memory, revision } = self
                .service
                .memory(
                    &self.session,
                    Request::Publish {
                        review,
                        operation: receipt.operation,
                    },
                )
                .await
                .unwrap()
            else {
                panic!("expected Saved");
            };
            (memory, revision)
        }

        fn draft(body: &str) -> Draft {
            Draft {
                content: body.into(),
                summary: "summary".into(),
                knowledge_type: "lesson".into(),
                title: "Title".into(),
                importance: "medium".into(),
                confidence: 0.9,
                ..Draft::default()
            }
        }

        async fn create(&self, body: &str) -> (String, i64) {
            self.publish(Change::Create {
                project: Some("proj".into()),
                draft: Self::draft(body),
            })
            .await
        }

        async fn principal(&self) -> IndexingPrincipal {
            self.service
                .indexing_principal(&self.session)
                .await
                .expect("principal")
        }

        async fn status(&self) -> ma_storage::IndexingStatus {
            let principal = self.principal().await;
            match self
                .service
                .indexing(&principal, IndexingCommand::Status)
                .await
                .expect("status")
            {
                IndexingResponse::Status(status) => status,
                other => panic!("expected Status {other:?}"),
            }
        }

        fn vector_root(&self) -> PathBuf {
            self.root.join("vectors")
        }

        fn api_state(&self, deps: Option<Arc<SemanticDeps>>) -> PersonalApiState {
            let config = AuthConfig::new(
                CookieMode::LoopbackHttp,
                vec!["http://127.0.0.1:9003".to_owned()],
                Vec::new(),
                16 * 1024,
                "memory-atlas",
            )
            .expect("auth config");
            PersonalApiState::new(
                self.service.clone(),
                AuthState::new(self.authority.clone(), config),
            )
            .with_semantic_deps(deps)
        }

        async fn hash_of(&self, memory: &str) -> (i64, String) {
            let Response::Document(document) = self
                .service
                .memory(
                    &self.session,
                    Request::Read {
                        memory: memory.to_owned(),
                    },
                )
                .await
                .unwrap()
            else {
                panic!("expected Document");
            };
            (
                document.metadata.base.revision,
                document.metadata.base.content_hash.clone(),
            )
        }

        async fn upsert_vector(
            &self,
            index: &VectorIndex,
            namespace: &str,
            memory: &str,
            revision: i64,
            content_hash: &str,
            vector: Vec<f32>,
        ) {
            let record = VectorRecord {
                vector_id: self.identity.vector_id(memory, revision, content_hash),
                memory: memory.to_owned(),
                revision,
                content_hash: content_hash.to_owned(),
                vector,
            };
            index
                .upsert(
                    namespace,
                    &self.identity.space_key(),
                    EMBEDDING_DIMENSIONS,
                    &[record],
                )
                .await
                .expect("upsert test vector");
        }

        async fn rebuild_keyword_index(&self) {
            let Response::Index(_) = self
                .service
                .memory(
                    &self.session,
                    Request::MaintainIndex(IndexMaintenance::Rebuild),
                )
                .await
                .unwrap()
            else {
                panic!("expected Index report");
            };
        }
    }

    struct FixedEmbedder(Vec<f32>);

    impl Embedder for FixedEmbedder {
        fn embed<'a>(
            &'a self,
            inputs: &'a [String],
        ) -> Pin<Box<dyn Future<Output = Result<Vec<Vec<f32>>, EmbeddingClientError>> + Send + 'a>>
        {
            Box::pin(async move { Ok(inputs.iter().map(|_| self.0.clone()).collect()) })
        }
    }

    struct FailingEmbedder;

    impl Embedder for FailingEmbedder {
        fn embed<'a>(
            &'a self,
            _inputs: &'a [String],
        ) -> Pin<Box<dyn Future<Output = Result<Vec<Vec<f32>>, EmbeddingClientError>> + Send + 'a>>
        {
            Box::pin(async move { Err(EmbeddingClientError::Unavailable) })
        }
    }

    /// Successful-embed totals for the MVP-03D live benchmark. Only
    /// calls that returned vectors are recorded, so the per-document
    /// quotients describe completed inference work.
    #[derive(Default)]
    struct EmbedTiming {
        calls: usize,
        docs: usize,
        wall_ms: u128,
        worker_ms: u64,
    }

    /// Wraps the REAL local client (never a fake) and records wall time
    /// plus the worker-reported `durationMs` of each successful call.
    /// Cloning shares the stats, so the indexing worker and the
    /// semantic-read deps in the benchmark write into one ledger.
    #[derive(Clone)]
    struct TimingEmbedder {
        inner: crate::embedding_client::LocalEmbeddingClient,
        stats: Arc<Mutex<EmbedTiming>>,
    }

    impl Embedder for TimingEmbedder {
        fn embed<'a>(
            &'a self,
            inputs: &'a [String],
        ) -> Pin<Box<dyn Future<Output = Result<Vec<Vec<f32>>, EmbeddingClientError>> + Send + 'a>>
        {
            Box::pin(async move {
                let started = Instant::now();
                let response = self.inner.embed(inputs).await?;
                let wall_ms = started.elapsed().as_millis();
                let mut stats = self.stats.lock().unwrap();
                stats.calls += 1;
                stats.docs += inputs.len();
                stats.wall_ms += wall_ms;
                stats.worker_ms += response.duration_ms;
                Ok(response.vectors)
            })
        }
    }

    /// Total bytes under `root`, recursively. Missing root counts 0.
    fn dir_bytes_recursive(root: &std::path::Path) -> u64 {
        let mut total: u64 = 0;
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if let Ok(metadata) = entry.metadata() {
                    total += metadata.len();
                }
            }
        }
        total
    }

    fn basis(index: usize) -> Vec<f32> {
        let mut vector = vec![0.0f32; EMBEDDING_DIMENSIONS];
        vector[index] = 1.0;
        vector
    }

    fn search_request(query: &str, mode: SearchMode) -> SearchRequest {
        SearchRequest {
            query: query.to_owned(),
            mode: Some(mode),
            limit: None,
            workspace: None,
            project_id: None,
            include_shared: false,
            knowledge_type: None,
            importance: None,
            tags: None,
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    async fn wait_until<F: Fn() -> bool>(what: &str, condition: F) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn idx08_worker_indexes_published_memory_without_manual_insertion() {
        let fixture = Fixture::new_async("e2e").await;
        let (memory, _) = fixture
            .create("worker indexed body about rust routing")
            .await;
        let principal = fixture.principal().await;
        let fake = FakeEmbedder::default();
        let calls = fake.calls.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let index = VectorIndex::new(fixture.vector_root());
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            fake,
            index.clone(),
            fixture.identity.clone(),
            stop.clone(),
        ));

        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let status = fixture.status().await;
            if status.counts.succeeded == 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "worker did not complete the job: {status:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(*calls.lock().unwrap(), 1, "one embed call for one document");

        let space = fixture.identity.space_key();
        assert_eq!(
            index
                .count(principal.namespace(), &space)
                .await
                .expect("count"),
            1
        );
        let hits = index
            .search(
                principal.namespace(),
                &space,
                EMBEDDING_DIMENSIONS,
                &vec![0.0; EMBEDDING_DIMENSIONS],
                4,
            )
            .await
            .expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].memory, memory);

        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn idx06_worker_never_embeds_archived_or_ineligible_documents() {
        let fixture = Fixture::new_async("eligibility").await;
        let (memory, _) = fixture.create("will be archived before indexing").await;
        // Archive before the worker ever runs: the embed job supersedes and
        // a purge job replaces it. The embedder must not be called for the
        // archived content; only the purge completes.
        let Response::Document(document) = fixture
            .service
            .memory(
                &fixture.session,
                Request::Read {
                    memory: memory.clone(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected Document");
        };
        assert_eq!(document.metadata.base.lifecycle, Lifecycle::Active);
        fixture
            .publish(Change::Archive {
                memory: memory.clone(),
                expected: document.integrity().unwrap(),
            })
            .await;

        let fake = FakeEmbedder::default();
        let calls = fake.calls.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            fake,
            VectorIndex::new(fixture.vector_root()),
            fixture.identity.clone(),
            stop.clone(),
        ));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let status = fixture.status().await;
            if status.counts.purged == 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "purge never completed: {status:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(
            *calls.lock().unwrap(),
            0,
            "archived content never reached inference"
        );
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn idx05_worker_records_unavailable_as_retryable_and_recovers() {
        let fixture = Fixture::new_async("retry").await;
        fixture.create("retryable worker body").await;
        let fake = FakeEmbedder {
            calls: Arc::new(Mutex::new(0)),
            fail_with: Some(EmbeddingClientError::Unavailable),
        };
        let calls = fake.calls.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            fake,
            VectorIndex::new(fixture.vector_root()),
            fixture.identity.clone(),
            stop.clone(),
        ));
        wait_until("a failed attempt to be recorded", || {
            *calls.lock().unwrap() >= 1
        })
        .await;
        // Publication and status stay healthy while inference is down.
        let status = fixture.status().await;
        assert_eq!(status.counts.failed_retryable, 1);
        assert_eq!(status.counts.succeeded, 0);
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn idx08_worker_stop_mid_lease_recovers_after_restart() {
        let fixture = Fixture::new_async("restart").await;
        fixture.create("restartable body").await;
        let principal = fixture.principal().await;
        // Claim manually, then never complete: the in-process equivalent of
        // a worker stopping mid-lease.
        let job = match fixture
            .service
            .indexing(
                &principal,
                IndexingCommand::Claim {
                    space_key: fixture.identity.space_key(),
                    limit: 1,
                    lease_seconds: 1,
                },
            )
            .await
            .expect("claim")
        {
            IndexingResponse::Claimed(mut jobs) => jobs.pop().expect("one job"),
            other => panic!("expected Claimed {other:?}"),
        };
        let _ = job;

        // A fresh worker run reclaims the job after lease expiry (1s lease,
        // storage claim reclaims expired leases) and completes it.
        let fake = FakeEmbedder::default();
        let stop = Arc::new(AtomicBool::new(false));
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            fake,
            VectorIndex::new(fixture.vector_root()),
            fixture.identity.clone(),
            stop.clone(),
        ));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let status = fixture.status().await;
            if status.counts.succeeded == 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "restart never completed: {status:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn idx05_worker_edit_leaves_exactly_one_vector_at_new_revision() {
        let fixture = Fixture::new_async("edit-stale").await;
        let (memory, _) = fixture.create("first revision body").await;
        let principal = fixture.principal().await;
        let fake = FakeEmbedder::default();
        let stop = Arc::new(AtomicBool::new(false));
        let index = VectorIndex::new(fixture.vector_root());
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            fake,
            index.clone(),
            fixture.identity.clone(),
            stop.clone(),
        ));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if fixture.status().await.counts.succeeded == 1 {
                break;
            }
            assert!(Instant::now() < deadline, "rev1 never indexed");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let space = fixture.identity.space_key();
        assert_eq!(
            index
                .count(principal.namespace(), &space)
                .await
                .expect("count"),
            1
        );

        let Response::Document(document) = fixture
            .service
            .memory(
                &fixture.session,
                Request::Read {
                    memory: memory.clone(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected Document");
        };
        fixture
            .publish(Change::Edit {
                memory: memory.clone(),
                expected: document.integrity().unwrap(),
                draft: Fixture::draft("second revision body"),
            })
            .await;

        // Poll succeeded first: because older vectors are pruned BEFORE
        // CompleteEmbed commits, count must already be 1 with zero race window.
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let succeeded = fixture.status().await.counts.succeeded;
            if succeeded == 2 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "rev2 never completed: succeeded={succeeded}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let (rev2, rev2_hash) = fixture.hash_of(&memory).await;
        assert_eq!(rev2, 2);
        let expected_rev2_vector_id = fixture.identity.vector_id(&memory, rev2, &rev2_hash);
        assert_eq!(
            index
                .count(principal.namespace(), &space)
                .await
                .expect("count"),
            1,
            "count is immediately 1 once rev2 succeeds with zero race window"
        );
        let hits = index
            .search(
                principal.namespace(),
                &space,
                EMBEDDING_DIMENSIONS,
                &vec![0.0; EMBEDDING_DIMENSIONS],
                10,
            )
            .await
            .expect("search");
        assert_eq!(hits.len(), 1, "exactly one vector row after edit");
        assert_eq!(hits[0].memory, memory);
        assert_eq!(hits[0].revision, 2, "surviving row is the new revision");
        assert_eq!(
            hits[0].vector_id, expected_rev2_vector_id,
            "surviving row matches exact rev2 vector identity"
        );
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;
    }

    /// Live end-to-end proof (MVP-03B): a published memory becomes
    /// searchable in LanceDB through the real Python worker and Ollama,
    /// with no manual vector insertion. Requires MVP03A_AI_BASE_URL and
    /// AI_INTERNAL_TOKEN in the environment (see the MVP-03A guide).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "live local embedding worker end-to-end"]
    async fn live_worker_indexes_published_memory_end_to_end() {
        use crate::ai_client::AiWorkerConfig;
        use crate::embedding_client::LocalEmbeddingClient as RealClient;
        use std::time::Duration as StdDuration;

        let fixture = Fixture::new_async("live-e2e").await;
        let (memory, _) = fixture
            .create("Rust HTTP routing and error handling in an API server")
            .await;
        let principal = fixture.principal().await;
        let base = std::env::var("MVP03A_AI_BASE_URL").expect("MVP03A_AI_BASE_URL must be set");
        let token = std::env::var("AI_INTERNAL_TOKEN").ok();
        let config = AiWorkerConfig::new(base, StdDuration::from_secs(120), token);
        let client = RealClient::new(&config, EMBEDDING_DIMENSIONS).expect("real client");
        assert!(client.health().await.expect("health"), "worker is healthy");

        let stop = Arc::new(AtomicBool::new(false));
        let index = VectorIndex::new(fixture.vector_root());
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            client,
            index.clone(),
            fixture.identity.clone(),
            stop.clone(),
        ));
        let started = Instant::now();
        let deadline = started + Duration::from_secs(180);
        loop {
            let status = fixture.status().await;
            if status.counts.succeeded == 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "live indexing never completed: {status:?}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        eprintln!(
            "live_e2e indexed memory={memory} in {}ms",
            started.elapsed().as_millis()
        );
        let space = fixture.identity.space_key();
        assert_eq!(
            index
                .count(principal.namespace(), &space)
                .await
                .expect("count"),
            1,
            "exactly one live vector row"
        );
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;
    }

    /// MVP-03D live benchmark harness (ignored; run by the parent with
    /// the real Python embedding worker and Ollama up, `--nocapture`).
    ///
    /// Publishes a deterministic 120-memory synthetic corpus, drives
    /// the real background worker (`LocalEmbeddingClient` inside a
    /// timing wrapper, never a fake) to indexed state, then times the
    /// semantic and hybrid read paths. Every number is one
    /// `BENCH ...` line; the test asserts only completion invariants
    /// (all 120 succeeded, searches return hits), never timing
    /// thresholds beyond the poll timeout. Numbers are evidence for
    /// the parent report, not gates.
    ///
    /// What each number measures, and its expected limiter:
    /// - `corpus_publish_ms`: publishing 120 memories through the
    ///   prepare/approve/publish flow. Limiter: storage round trips,
    ///   not inference (the worker runs alongside).
    /// - `publish_done_to_all_succeeded_ms`: drain after the last
    ///   publish until the ledger reports 120 succeeded. Limiter:
    ///   Ollama inference latency (worker claims batches of
    ///   `CLAIM_BATCH` = 2). Near zero means indexing kept pace with
    ///   publishing, not that indexing is free.
    /// - `index_wall_ms` / `index_throughput_per_sec`: worker start to
    ///   all-succeeded, and 120 over that wall time. Pipeline
    ///   throughput bounded by the slower of publishing or inference;
    ///   it is not a pure inference rate.
    /// - `ollama_embed_ms_per_doc`: worker-reported `durationMs`
    ///   summed over successful indexing embed calls, per document.
    ///   Limiter: model inference; the first call also pays model
    ///   load. `embed_wall_ms_per_doc` is the client-side wall-time
    ///   quotient, so HTTP/validation overhead shows as the gap.
    /// - `ann_search_ms`: one full semantic request per query (query
    ///   embedding via Ollama, LanceDB ANN, storage revalidation)
    ///   through `execute_search`. Limiter: query inference latency;
    ///   the ANN scan over 120 rows is not the bound. This is not a
    ///   pure ANN timing.
    /// - `hybrid_search_ms`: the semantic request plus the keyword
    ///   leg and fusion (keyword index rebuilt before the loop, so
    ///   rebuild time is excluded).
    /// - `context_compile_ms`: hybrid context compilation (retrieval,
    ///   canonical re-reads, budget fitting) over 10 queries. Limiter:
    ///   query inference latency, as with hybrid search.
    /// - `lance_dir_bytes`: total bytes under the temp vector root
    ///   after indexing. Limiter: LanceDB segment/layout overhead.
    ///
    /// The poll timeout is 150s from worker start. On timeout the
    /// BENCH lines already printed carry `succeeded=<n>` and
    /// `timed_out=true`, and the completion assert fails loudly
    /// instead of the test hanging.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "live MVP-03D benchmarks against the real local embedding worker"]
    async fn mvp03d_live_benchmarks() {
        use crate::ai_client::AiWorkerConfig;
        use crate::embedding_client::LocalEmbeddingClient as RealClient;
        use std::time::Duration as StdDuration;

        const CORPUS_DOCS: usize = 120;
        const POLL_TIMEOUT: Duration = Duration::from_secs(150);
        const TOPICS: [(&str, &str, &str); 12] = [
            (
                "rust-http",
                "Rust HTTP routing",
                "route handlers, middleware order and typed error responses in a Rust API server",
            ),
            (
                "css-layout",
                "CSS layout",
                "flexbox and grid layout, responsive breakpoints and visual spacing for web pages",
            ),
            (
                "db-migration",
                "database migration",
                "schema migrations, index backfills and rollback safety for relational databases",
            ),
            (
                "sourdough",
                "sourdough baking",
                "starter feeding schedules, hydration ratios and oven spring when baking bread at home",
            ),
            (
                "tls-handshake",
                "TLS handshake",
                "certificate chains, cipher negotiation and session resumption during a TLS handshake",
            ),
            (
                "git-rebase",
                "git rebase",
                "interactive rebase conflict resolution and keeping a feature branch current",
            ),
            (
                "raft-consensus",
                "Raft consensus",
                "leader election, log replication and commit safety in a Raft consensus cluster",
            ),
            (
                "home-network",
                "home networking",
                "router placement, mesh Wi-Fi coverage and VLAN segmentation for a home network",
            ),
            (
                "sql-indexes",
                "SQL indexes",
                "btree index selectivity, covering indexes and query plans for slow SQL queries",
            ),
            (
                "photo-backup",
                "photo backup",
                "3-2-1 backup rules, checksum verification and restoring a photo archive",
            ),
            (
                "event-loop",
                "event loops",
                "tokio task scheduling, blocking work isolation and backpressure in async runtimes",
            ),
            (
                "keyboard-setup",
                "keyboard setup",
                "key remapping layers, switch feel and ergonomics for a mechanical keyboard desk setup",
            ),
        ];

        fn summary(samples: &[u128]) -> (u128, u128, u128) {
            let mut sorted = samples.to_vec();
            sorted.sort_unstable();
            (
                sorted[0],
                sorted[sorted.len() / 2],
                sorted[sorted.len() - 1],
            )
        }

        let fixture = Fixture::new_async("live-bench").await;
        let principal = fixture.principal().await;
        let base = std::env::var("MVP03A_AI_BASE_URL").expect("MVP03A_AI_BASE_URL must be set");
        let token = std::env::var("AI_INTERNAL_TOKEN").ok();
        let config = AiWorkerConfig::new(base, StdDuration::from_secs(120), token);
        let real_client = RealClient::new(&config, EMBEDDING_DIMENSIONS).expect("real client");
        assert!(
            real_client.health().await.expect("health"),
            "worker is healthy"
        );
        let timing = TimingEmbedder {
            inner: real_client,
            stats: Arc::new(Mutex::new(EmbedTiming::default())),
        };

        // Start the real worker first so indexing overlaps publishing,
        // exactly as in production; `index_wall_ms` covers both.
        let stop = Arc::new(AtomicBool::new(false));
        let index = VectorIndex::new(fixture.vector_root());
        let worker_started = Instant::now();
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            timing.clone(),
            index.clone(),
            fixture.identity.clone(),
            stop.clone(),
        ));

        let publish_started = Instant::now();
        for doc in 0..CORPUS_DOCS {
            let (slug, title_phrase, body_phrase) = TOPICS[doc % TOPICS.len()];
            let variant = doc / TOPICS.len();
            let draft = Draft {
                title: format!("{title_phrase} handbook part {variant}"),
                summary: format!("benchmark notes for {slug} part {variant}"),
                content: format!(
                    "Synthetic benchmark memory {doc} about {slug}. Variant {variant} covers {body_phrase}, with worked example {} for the {slug} case.",
                    variant * 7 + 1
                ),
                knowledge_type: "lesson".into(),
                importance: "medium".into(),
                confidence: 0.9,
                ..Draft::default()
            };
            fixture
                .publish(Change::Create {
                    project: Some("proj".into()),
                    draft,
                })
                .await;
        }
        let publish_ms = publish_started.elapsed().as_millis();
        let publish_done = Instant::now();

        let deadline = worker_started + POLL_TIMEOUT;
        let succeeded = loop {
            let succeeded = fixture.status().await.counts.succeeded;
            if succeeded >= CORPUS_DOCS || Instant::now() >= deadline {
                break succeeded;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        let timed_out = succeeded < CORPUS_DOCS;
        let index_wall_ms = worker_started.elapsed().as_millis();
        let drain_ms = publish_done.elapsed().as_millis();
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;

        let (embed_calls, embed_docs, embed_wall_ms, embed_worker_ms) = {
            let stats = timing.stats.lock().unwrap();
            (stats.calls, stats.docs, stats.wall_ms, stats.worker_ms)
        };
        let ollama_ms_per_doc = if embed_docs > 0 {
            embed_worker_ms / embed_docs as u64
        } else {
            0
        };
        let embed_wall_ms_per_doc = if embed_docs > 0 {
            embed_wall_ms / embed_docs as u128
        } else {
            0
        };
        let throughput_per_sec = if index_wall_ms > 0 {
            CORPUS_DOCS as f64 * 1000.0 / index_wall_ms as f64
        } else {
            0.0
        };
        let lance_dir_bytes = dir_bytes_recursive(&fixture.vector_root());
        eprintln!(
            "BENCH corpus_publish_ms={publish_ms} publish_done_to_all_succeeded_ms={drain_ms} index_wall_ms={index_wall_ms} docs={CORPUS_DOCS} succeeded={succeeded} timed_out={timed_out}"
        );
        eprintln!("BENCH index_throughput_per_sec={throughput_per_sec:.2}");
        eprintln!(
            "BENCH ollama_embed_ms_per_doc={ollama_ms_per_doc} embed_wall_ms_per_doc={embed_wall_ms_per_doc} embed_calls={embed_calls} embed_docs={embed_docs}"
        );
        eprintln!("BENCH lance_dir_bytes={lance_dir_bytes}");
        assert!(
            !timed_out,
            "live benchmark indexing timed out: succeeded={succeeded}/{CORPUS_DOCS}"
        );

        let space = fixture.identity.space_key();
        assert_eq!(
            index
                .count(principal.namespace(), &space)
                .await
                .expect("count"),
            CORPUS_DOCS,
            "exactly one live vector row per benchmark document"
        );

        // Semantic read path: same real client, through SemanticDeps.
        let deps = Arc::new(SemanticDeps::new(
            index.clone(),
            fixture.identity.clone(),
            Arc::new(timing),
        ));
        let state = fixture.api_state(Some(deps));
        let mut ann_samples: Vec<u128> = Vec::new();
        let mut ann_min_hits = usize::MAX;
        for query_index in 0..30 {
            let (_, title_phrase, _) = TOPICS[query_index % TOPICS.len()];
            let query = format!("How do I approach {title_phrase} in practice?");
            let started = Instant::now();
            let envelope = execute_search(
                &state,
                Actor::Owner(&fixture.session),
                search_request(&query, SearchMode::Semantic),
            )
            .await
            .expect("semantic benchmark search");
            ann_samples.push(started.elapsed().as_millis());
            ann_min_hits = ann_min_hits.min(envelope.results.len());
        }
        let (ann_min, ann_median, ann_max) = summary(&ann_samples);
        eprintln!(
            "BENCH ann_search_ms min={ann_min} median={ann_median} max={ann_max} n={} min_hits={ann_min_hits}",
            ann_samples.len()
        );
        assert!(
            ann_min_hits > 0,
            "every semantic benchmark query returned hits"
        );

        fixture.rebuild_keyword_index().await;
        let mut hybrid_samples: Vec<u128> = Vec::new();
        let mut hybrid_min_hits = usize::MAX;
        for query_index in 0..10 {
            let (_, title_phrase, _) = TOPICS[query_index % TOPICS.len()];
            let query = format!("How do I approach {title_phrase} in practice?");
            let started = Instant::now();
            let envelope = execute_search(
                &state,
                Actor::Owner(&fixture.session),
                search_request(&query, SearchMode::Hybrid),
            )
            .await
            .expect("hybrid benchmark search");
            hybrid_samples.push(started.elapsed().as_millis());
            hybrid_min_hits = hybrid_min_hits.min(envelope.results.len());
        }
        let (hybrid_min, hybrid_median, hybrid_max) = summary(&hybrid_samples);
        eprintln!(
            "BENCH hybrid_search_ms min={hybrid_min} median={hybrid_median} max={hybrid_max} n={} min_hits={hybrid_min_hits}",
            hybrid_samples.len()
        );
        assert!(
            hybrid_min_hits > 0,
            "every hybrid benchmark query returned hits"
        );

        // Context compile (MA-MVP-B): hybrid retrieval plus canonical
        // re-reads and budget fitting, 10 queries, print-only timings.
        let mut context_samples: Vec<u128> = Vec::new();
        for query_index in 0..10 {
            let (_, title_phrase, _) = TOPICS[query_index % TOPICS.len()];
            let query = format!("How do I approach {title_phrase} in practice?");
            let started = Instant::now();
            let _package = execute_context_compile(
                &state,
                Actor::Owner(&fixture.session),
                ContextRequest {
                    query,
                    mode: None,
                    project_id: None,
                    include_shared: false,
                    knowledge_type: None,
                    importance: None,
                    tags: None,
                    workspace: None,
                    max_items: None,
                    budget_chars: None,
                    budget_tokens: None,
                    include_content: None,
                },
            )
            .await
            .expect("context compile benchmark");
            context_samples.push(started.elapsed().as_millis());
        }
        let (context_min, context_median, context_max) = summary(&context_samples);
        eprintln!(
            "BENCH context_compile_ms min={context_min} median={context_median} max={context_max} n={}",
            context_samples.len()
        );
    }

    /// IDX-07 recovery (MVP-03D): dropping the entire LanceDB vector
    /// root is detected by a fresh worker loop (ledger succeeded
    /// count vs actual vector rows mismatch triggers `RebuildMissing`)
    /// and every vector is rebuilt without manual intervention.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn idx07_lancedb_drop_recovery_rebuilds_vectors_on_fresh_worker() {
        let fixture = Fixture::new_async("lance-drop-recovery").await;
        for body in [
            "recovery body one about rust routing",
            "recovery body two about baking bread",
            "recovery body three about database indexes",
        ] {
            fixture.create(body).await;
        }
        let principal = fixture.principal().await;
        let space = fixture.identity.space_key();
        let namespace = principal.namespace();

        let stop = Arc::new(AtomicBool::new(false));
        let index = VectorIndex::new(fixture.vector_root());
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            FakeEmbedder::default(),
            index.clone(),
            fixture.identity.clone(),
            stop.clone(),
        ));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if fixture.status().await.counts.succeeded == 3 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "initial indexing never completed"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(
            index.count(namespace, &space).await.expect("count"),
            3,
            "three live vector rows before the drop"
        );
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;

        // Drop the entire vector root: the derived index is gone, the
        // canonical ledger still says 3 succeeded.
        std::fs::remove_dir_all(fixture.vector_root()).expect("drop vector root");
        assert_eq!(
            index
                .count(namespace, &space)
                .await
                .expect("count after drop"),
            0,
            "vector root really gone"
        );

        // A fresh worker loop reconciles, sees count 0 != succeeded 3,
        // resets the jobs and re-embeds them on its own.
        let fake = FakeEmbedder::default();
        let calls = fake.calls.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let rebuilt_index = VectorIndex::new(fixture.vector_root());
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            fake,
            rebuilt_index.clone(),
            fixture.identity.clone(),
            stop.clone(),
        ));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let count = rebuilt_index
                .count(namespace, &space)
                .await
                .expect("count during recovery");
            let succeeded = fixture.status().await.counts.succeeded;
            if count == 3 && succeeded == 3 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "vectors never rebuilt after LanceDB drop: count={count} succeeded={succeeded}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            *calls.lock().unwrap() > 0,
            "recovery re-embedded through the fresh worker loop"
        );
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;
    }

    #[test]
    fn idx02_namespace_isolation_uses_distinct_digests_per_repository() {
        // Structural half: distinct repository ids derive distinct
        // namespaces in the service; the LanceDB directory layout was
        // proven digest-scoped in EMB-04 tests. Runtime proof is the
        // two-fixture storage test in ma-storage.
        use ma_storage::Normalization;
        let a = default_identity();
        let b = EmbeddingIdentity::new(
            "ollama",
            "nomic-embed-text",
            "other-revision",
            768,
            "plain-v1",
            Normalization::L2 { epsilon: 1e-12 },
        )
        .unwrap();
        assert_ne!(a.space_key(), b.space_key());
    }

    /// EMB-08: semantic happy path through the service returns only
    /// canonical-revalidated hits; a stale-revision ANN row at the exact
    /// query vector is excluded by storage, never disclosed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn emb08_semantic_happy_path_returns_only_revalidated_hits() {
        let fixture = Fixture::new_async("semantic-happy").await;
        let (a, _) = fixture.create("alpha body about rust routing").await;
        let (b, _) = fixture.create("beta body about cooking bread").await;
        let namespace = fixture
            .service
            .semantic_namespace(&fixture.session)
            .await
            .expect("namespace");
        let index = VectorIndex::new(fixture.vector_root());
        // Drive both ledger jobs to succeeded first: readiness counts
        // current heads with a succeeded job, so a ledger-complete
        // fixture is what makes this happy path non-degraded. The
        // manual upserts below only fix deterministic ANN distances.
        let stop = Arc::new(AtomicBool::new(false));
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            FakeEmbedder::default(),
            index.clone(),
            fixture.identity.clone(),
            stop.clone(),
        ));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if fixture.status().await.counts.succeeded == 2 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "worker never completed both jobs"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;
        let (rev_a, hash_a) = fixture.hash_of(&a).await;
        let (rev_b, hash_b) = fixture.hash_of(&b).await;
        fixture
            .upsert_vector(&index, &namespace, &a, rev_a, &hash_a, basis(0))
            .await;
        fixture
            .upsert_vector(&index, &namespace, &b, rev_b, &hash_b, basis(1))
            .await;
        // Stale row: same memory and hash, wrong revision, exact query vector.
        fixture
            .upsert_vector(&index, &namespace, &a, 99, &hash_a, basis(0))
            .await;

        let deps = Arc::new(SemanticDeps::new(
            index,
            fixture.identity.clone(),
            Arc::new(FixedEmbedder(basis(0))),
        ));
        let state = fixture.api_state(Some(deps));
        let envelope = execute_search(
            &state,
            Actor::Owner(&fixture.session),
            search_request("paraphrase about rust", SearchMode::Semantic),
        )
        .await
        .expect("semantic search");
        assert_eq!(envelope.mode, "semantic");
        assert!(envelope.semantic_available);
        assert!(!envelope.degraded);
        let ids: Vec<&str> = envelope
            .results
            .iter()
            .map(|result| result.memory.id.as_str())
            .collect();
        assert_eq!(ids, vec![a.as_str(), b.as_str()], "stale row excluded");
        assert!(envelope
            .results
            .iter()
            .all(|result| result.source == "semantic"));
        assert!(envelope.results[0].snippet.contains("rust routing"));
    }

    /// EMB-11: hybrid fusion through the service orders by RRF and labels
    /// provenance per leg.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn emb11_hybrid_fusion_through_service_orders_and_labels_both() {
        let fixture = Fixture::new_async("hybrid-fusion").await;
        let (a, _) = fixture.create("sharedtoken alpha uniquealpha").await;
        let (b, _) = fixture.create("sharedtoken beta uniquebeta").await;
        fixture.rebuild_keyword_index().await;
        let namespace = fixture
            .service
            .semantic_namespace(&fixture.session)
            .await
            .expect("namespace");
        let index = VectorIndex::new(fixture.vector_root());
        // Only B is in the vector index; A arrives from the keyword leg.
        let (rev_b, hash_b) = fixture.hash_of(&b).await;
        fixture
            .upsert_vector(&index, &namespace, &b, rev_b, &hash_b, basis(0))
            .await;

        let deps = Arc::new(SemanticDeps::new(
            index,
            fixture.identity.clone(),
            Arc::new(FixedEmbedder(basis(0))),
        ));
        let state = fixture.api_state(Some(deps));
        let envelope = execute_search(
            &state,
            Actor::Owner(&fixture.session),
            search_request("sharedtoken", SearchMode::Hybrid),
        )
        .await
        .expect("hybrid search");
        assert_eq!(envelope.mode, "hybrid");
        assert!(envelope.semantic_available);
        // MA-MVP-A-R1 completeness, current-head readiness: neither
        // ledger job has succeeded (B's vector was upserted manually,
        // bypassing the worker), so ready_heads (0) < active_heads
        // (2), the semantic leg is incomplete, and the hybrid
        // envelope reports degraded while keeping the hybrid label.
        assert!(envelope.degraded);
        let order: Vec<(&str, &str)> = envelope
            .results
            .iter()
            .map(|result| (result.memory.id.as_str(), result.source))
            .collect();
        assert_eq!(
            order,
            vec![(b.as_str(), "both"), (a.as_str(), "keyword")],
            "semantic rank lifts B above A under RRF"
        );
    }

    /// EMB-08/09 fallback: a failing embedder degrades hybrid to labeled
    /// keyword results, and semantic mode answers sanitized 503, never an
    /// empty 200. Absent deps behave the same.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn emb08_hybrid_degrades_and_semantic_503_when_embedder_fails() {
        let fixture = Fixture::new_async("hybrid-degrade").await;
        let (a, _) = fixture.create("failingtoken body").await;
        fixture.rebuild_keyword_index().await;

        let deps = Arc::new(SemanticDeps::new(
            VectorIndex::new(fixture.vector_root()),
            fixture.identity.clone(),
            Arc::new(FailingEmbedder),
        ));
        let state = fixture.api_state(Some(deps));
        let envelope = execute_search(
            &state,
            Actor::Owner(&fixture.session),
            search_request("failingtoken", SearchMode::Hybrid),
        )
        .await
        .expect("degraded hybrid search");
        assert_eq!(envelope.mode, "keyword");
        assert!(!envelope.semantic_available);
        assert!(envelope.degraded);
        assert_eq!(envelope.results.len(), 1);
        assert_eq!(envelope.results[0].memory.id, a);
        assert_eq!(envelope.results[0].source, "keyword");

        let error = execute_search(
            &state,
            Actor::Owner(&fixture.session),
            search_request("failingtoken", SearchMode::Semantic),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error.code, "temporarily_unavailable");

        let bare = fixture.api_state(None);
        let error = execute_search(
            &bare,
            Actor::Owner(&fixture.session),
            search_request("failingtoken", SearchMode::Semantic),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error.code, "temporarily_unavailable");
    }

    // -- MA-MVP-A-R1 reproduction: missing/partial index vs ledger history ---------
    //
    // Semantic search must never answer an authoritative empty 200 when
    // the ledger says work was indexed but the vector space is missing,
    // partial, corrupted or under a different model identity. A truly
    // empty repository (nothing published, nothing indexed) stays an
    // honest empty Ok envelope.

    async fn r1_publish_and_index(fixture: &Fixture, bodies: &[&str]) -> Vec<(String, i64)> {
        let mut created = Vec::new();
        for body in bodies {
            created.push(fixture.create(body).await);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let index = VectorIndex::new(fixture.vector_root());
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            FakeEmbedder::default(),
            index,
            fixture.identity.clone(),
            stop.clone(),
        ));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if fixture.status().await.counts.succeeded == bodies.len() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "indexing never completed for {} bodies",
                bodies.len()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;
        created
    }

    fn r1_semantic_state(fixture: &Fixture, identity: EmbeddingIdentity) -> PersonalApiState {
        fixture.api_state(Some(Arc::new(SemanticDeps::new(
            VectorIndex::new(fixture.vector_root()),
            identity,
            Arc::new(FixedEmbedder(basis(0))),
        ))))
    }

    fn r1_expect_unavailable(
        result: Result<crate::personal_api::SearchEnvelope, crate::personal_api::ApiError>,
        label: &str,
    ) {
        match result {
            Ok(envelope) => panic!(
                "{label}: expected temporarily_unavailable (503), got Ok envelope \
                 mode={} semantic_available={} degraded={} results={}",
                envelope.mode,
                envelope.semantic_available,
                envelope.degraded,
                envelope.results.len()
            ),
            Err(error) => {
                assert_eq!(
                    error.status,
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "{label}: status"
                );
                assert_eq!(error.code, "temporarily_unavailable", "{label}: code");
            }
        }
    }

    /// R1-02: ledger history exists (2 succeeded) but the whole vector
    /// root was deleted. Semantic mode must answer 503-class
    /// unavailable, never an empty Ok envelope.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_semantic_missing_index_with_ledger_history_is_unavailable_not_empty_ok() {
        let fixture = Fixture::new_async("r1-missing-index-ledger").await;
        r1_publish_and_index(
            &fixture,
            &[
                "missing index body one about rust routing",
                "missing index body two about baking bread",
            ],
        )
        .await;
        assert_eq!(
            fixture.status().await.counts.succeeded,
            2,
            "ledger history exists before the vector root is dropped"
        );

        std::fs::remove_dir_all(fixture.vector_root()).expect("drop vector root");
        assert!(
            !fixture.vector_root().exists(),
            "vector root really gone before the search"
        );

        let state = r1_semantic_state(&fixture, fixture.identity.clone());
        let result = execute_search(
            &state,
            Actor::Owner(&fixture.session),
            search_request("rust routing", SearchMode::Semantic),
        )
        .await;
        r1_expect_unavailable(result, "missing index with ledger history");
    }

    /// R1-02: a fresh repository with zero memories and no vector
    /// directory is legitimately empty: Ok envelope, no results,
    /// semanticAvailable=true, degraded=false.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_semantic_valid_empty_repository_returns_ok_empty_envelope() {
        let fixture = Fixture::new_async("r1-valid-empty").await;
        assert!(!fixture.vector_root().exists(), "no vector directory yet");

        let state = r1_semantic_state(&fixture, fixture.identity.clone());
        let envelope = execute_search(
            &state,
            Actor::Owner(&fixture.session),
            search_request("anything at all", SearchMode::Semantic),
        )
        .await
        .expect("valid empty semantic search is an Ok envelope");
        assert_eq!(envelope.mode, "semantic");
        assert!(
            envelope.results.is_empty(),
            "nothing published, nothing to return"
        );
        assert!(envelope.semantic_available);
        assert!(!envelope.degraded);
    }

    /// R1-02, current-head readiness: ledger jobs all succeeded
    /// (ready_heads == active_heads == 3) but the vector index holds
    /// only 1 of the 3 rows. Ledger readiness cannot see that row
    /// loss, so semantic search itself must report degraded with the
    /// surviving hit. The worker startup compare (rows vs ready
    /// heads) then detects it, resets the succeeded jobs and rebuilds
    /// every row, after which semantic search is complete again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_partial_index_rebuilt_on_worker_startup() {
        let fixture = Fixture::new_async("r1-partial-index").await;
        let created = r1_publish_and_index(
            &fixture,
            &[
                "partial body one about rust routing",
                "partial body two about baking bread",
                "partial body three about database indexes",
            ],
        )
        .await;
        assert_eq!(fixture.status().await.counts.succeeded, 3);
        let namespace = fixture.principal().await.namespace().to_owned();
        let space = fixture.identity.space_key();
        let index = VectorIndex::new(fixture.vector_root());
        assert_eq!(
            index.count(&namespace, &space).await.expect("count"),
            3,
            "three live vector rows before the partial deletion"
        );

        // Delete rows 2 and 3 directly, leaving only the first memory.
        for (memory, revision) in [&created[1], &created[2]] {
            let (stored_revision, hash) = fixture.hash_of(memory).await;
            assert_eq!(stored_revision, *revision);
            let vector_id = fixture.identity.vector_id(memory, *revision, &hash);
            index
                .delete_vector(&namespace, &space, &vector_id)
                .await
                .expect("delete vector row");
        }
        assert_eq!(
            index.count(&namespace, &space).await.expect("count"),
            1,
            "only one of the three ledger-succeeded rows remains in the index"
        );
        assert_eq!(
            fixture.status().await.counts.succeeded,
            3,
            "ledger still reports all three jobs succeeded"
        );

        // Phase (a): with the ledger intact, search itself sees the
        // row loss (rows 1 < ready_heads 3) and reports degraded
        // while still serving the surviving hit.
        let state = r1_semantic_state(&fixture, fixture.identity.clone());
        let envelope = execute_search(
            &state,
            Actor::Owner(&fixture.session),
            search_request("rust routing", SearchMode::Semantic),
        )
        .await
        .expect("present table still answers semantically");
        assert_eq!(envelope.mode, "semantic");
        assert!(
            envelope.degraded,
            "two rows lost under an intact ledger: degraded must be true"
        );
        assert_eq!(
            envelope.results.len(),
            1,
            "only the surviving row is served"
        );
        assert_eq!(envelope.results[0].memory.id, created[0].0);

        // A fresh worker loop sees rows (1) != ready_heads (3) at
        // startup, resets the succeeded jobs and re-embeds them.
        let stop = Arc::new(AtomicBool::new(false));
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            FakeEmbedder::default(),
            index.clone(),
            fixture.identity.clone(),
            stop.clone(),
        ));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let count = index.count(&namespace, &space).await.expect("count");
            let succeeded = fixture.status().await.counts.succeeded;
            if count == 3 && succeeded == 3 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "partial index never rebuilt: count={count} succeeded={succeeded}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;

        // Phase (b): after the startup rebuild, rows == ready_heads
        // again, so semantic search is no longer degraded.
        let state = r1_semantic_state(&fixture, fixture.identity.clone());
        let envelope = execute_search(
            &state,
            Actor::Owner(&fixture.session),
            search_request("rust routing", SearchMode::Semantic),
        )
        .await
        .expect("rebuilt index serves semantic search");
        assert_eq!(envelope.mode, "semantic");
        assert!(
            !envelope.degraded,
            "all current heads ready and rebuilt: degraded must be false"
        );
        assert_eq!(envelope.results.len(), 3, "every rebuilt row is served");
        let mut ids: Vec<&str> = envelope
            .results
            .iter()
            .map(|result| result.memory.id.as_str())
            .collect();
        ids.sort_unstable();
        let mut wanted: Vec<&str> = created.iter().map(|(memory, _)| memory.as_str()).collect();
        wanted.sort_unstable();
        assert_eq!(ids, wanted);
    }

    /// R1-02 regression: after a full edit cycle the global succeeded
    /// total is 2 (both revisions stay in the ledger forever) while
    /// live rows are 1, so the old rows-vs-global rule reported
    /// degraded=true forever in normal operation. Current-head
    /// readiness is 1 of 1, so the envelope is not degraded and the
    /// hit is the new revision.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_semantic_after_edit_cycle_not_degraded() {
        let fixture = Fixture::new_async("r1-edit-cycle").await;
        let (memory, _) = fixture
            .create("first revision body about rust routing")
            .await;
        let principal = fixture.principal().await;
        let stop = Arc::new(AtomicBool::new(false));
        let index = VectorIndex::new(fixture.vector_root());
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            FakeEmbedder::default(),
            index.clone(),
            fixture.identity.clone(),
            stop.clone(),
        ));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if fixture.status().await.counts.succeeded == 1 {
                break;
            }
            assert!(Instant::now() < deadline, "rev1 never indexed");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let Response::Document(document) = fixture
            .service
            .memory(
                &fixture.session,
                Request::Read {
                    memory: memory.clone(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected Document");
        };
        fixture
            .publish(Change::Edit {
                memory: memory.clone(),
                expected: document.integrity().unwrap(),
                draft: Fixture::draft("second revision body about baking bread"),
            })
            .await;
        let space = fixture.identity.space_key();
        loop {
            let succeeded = fixture.status().await.counts.succeeded;
            let count = index
                .count(principal.namespace(), &space)
                .await
                .expect("count");
            if succeeded == 2 && count == 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "edit cycle never converged: succeeded={succeeded} count={count}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;

        let state = r1_semantic_state(&fixture, fixture.identity.clone());
        let envelope = execute_search(
            &state,
            Actor::Owner(&fixture.session),
            search_request("baking bread", SearchMode::Semantic),
        )
        .await
        .expect("semantic search after edit cycle");
        assert_eq!(envelope.mode, "semantic");
        assert!(envelope.semantic_available);
        assert!(
            !envelope.degraded,
            "global succeeded is 2 but the current head is ready: not degraded"
        );
        assert_eq!(envelope.results.len(), 1);
        assert_eq!(envelope.results[0].memory.id, memory);
        assert_eq!(
            envelope.results[0].memory.revision, 2,
            "hit is the new revision"
        );
        assert_eq!(envelope.results[0].source, "semantic");
    }

    /// R1-02 regression: when the current head's job fails, the old
    /// rule excluded failed heads from expected and could report a
    /// false ready. Readiness is 0 of 1, so the envelope is degraded
    /// even though the table is present.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_semantic_failed_current_head_reports_degraded() {
        let fixture = Fixture::new_async("r1-failed-head").await;
        let created =
            r1_publish_and_index(&fixture, &["head failure body about rust routing"]).await;
        let memory = created[0].0.clone();

        let Response::Document(document) = fixture
            .service
            .memory(
                &fixture.session,
                Request::Read {
                    memory: memory.clone(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected Document");
        };
        fixture
            .publish(Change::Edit {
                memory: memory.clone(),
                expected: document.integrity().unwrap(),
                draft: Fixture::draft("head failure body about database indexes"),
            })
            .await;

        // A worker whose embedder always fails: the new head job
        // lands in failed_retryable and never succeeds.
        let stop = Arc::new(AtomicBool::new(false));
        let handle = tokio::spawn(run_indexing_loop(
            fixture.service.clone(),
            FailingEmbedder,
            VectorIndex::new(fixture.vector_root()),
            fixture.identity.clone(),
            stop.clone(),
        ));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if fixture.status().await.counts.failed_retryable >= 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "head job never recorded a failed attempt"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        stop.store(true, Ordering::SeqCst);
        let _ = tokio::time::timeout(Duration::from_secs(10), handle).await;

        let state = r1_semantic_state(&fixture, fixture.identity.clone());
        let envelope = execute_search(
            &state,
            Actor::Owner(&fixture.session),
            search_request("database indexes", SearchMode::Semantic),
        )
        .await
        .expect("present table still answers semantically");
        assert_eq!(envelope.mode, "semantic");
        assert!(envelope.semantic_available);
        assert!(
            envelope.degraded,
            "current head job failed_retryable: ready_heads < active_heads"
        );
        assert!(
            envelope.results.is_empty(),
            "only the stale rev1 row remains and revalidation excludes it"
        );
    }

    /// R1-02: a present but corrupted vectors.lance dataset is a
    /// backend failure at the execute_search level: 503-class error.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_semantic_corrupted_present_dataset_is_unavailable() {
        let fixture = Fixture::new_async("r1-corrupted-dataset").await;
        r1_publish_and_index(&fixture, &["corruption body about rust routing"]).await;
        assert_eq!(fixture.status().await.counts.succeeded, 1);
        let namespace = fixture.principal().await.namespace().to_owned();
        let space = fixture.identity.space_key();
        let index = VectorIndex::new(fixture.vector_root());
        assert_eq!(
            index.count(&namespace, &space).await.expect("count"),
            1,
            "healthy dataset present before corruption"
        );

        let dataset = fixture
            .vector_root()
            .join(&namespace)
            .join(&space[..16])
            .join("vectors.lance");
        std::fs::remove_dir_all(&dataset).expect("remove dataset");
        std::fs::write(&dataset, b"MA-MVP-A-R1 garbage, not a LanceDB dataset")
            .expect("write garbage dataset");

        let state = r1_semantic_state(&fixture, fixture.identity.clone());
        let result = execute_search(
            &state,
            Actor::Owner(&fixture.session),
            search_request("rust routing", SearchMode::Semantic),
        )
        .await;
        r1_expect_unavailable(result, "corrupted present dataset");
    }

    /// R1-05: memories indexed under the fixture identity (rev-A
    /// equivalent, the local default). SemanticDeps built with a
    /// different identity (rev-B) over a fresh, missing rev-B space
    /// must not answer an authoritative empty 200 while rev-A ledger
    /// jobs exist: unavailable-class error per the R1-02 rule.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_semantic_model_mismatch_missing_space_is_unavailable_not_empty_ok() {
        use ma_storage::Normalization;

        let fixture = Fixture::new_async("r1-model-mismatch").await;
        r1_publish_and_index(
            &fixture,
            &[
                "model mismatch body one about rust routing",
                "model mismatch body two about baking bread",
            ],
        )
        .await;
        assert_eq!(
            fixture.status().await.counts.succeeded,
            2,
            "ledger jobs exist under the fixture identity"
        );

        let other_identity = EmbeddingIdentity::new(
            "ollama",
            "nomic-embed-text",
            "rev-b",
            768,
            "plain-v1",
            Normalization::L2 { epsilon: 1e-12 },
        )
        .expect("valid other identity");
        assert_ne!(
            other_identity.space_key(),
            fixture.identity.space_key(),
            "rev-B space differs from the indexed rev-A space"
        );

        let state = r1_semantic_state(&fixture, other_identity);
        let result = execute_search(
            &state,
            Actor::Owner(&fixture.session),
            search_request("rust routing", SearchMode::Semantic),
        )
        .await;
        r1_expect_unavailable(result, "model mismatch with missing rev-B space");
    }

    #[test]
    fn worker_config_absent_without_env() {
        assert!(worker_config_from_lookup(|_| None).is_none());
        let configured = worker_config_from_lookup(|key| match key {
            "AI_BASE_URL" => Some("http://127.0.0.1:4320".to_owned()),
            "AI_INTERNAL_TOKEN" => Some("test-token".to_owned()),
            _ => None,
        });
        assert!(configured.is_some());
    }

    #[derive(Default)]
    struct RecordingEmbedder {
        inputs: Arc<Mutex<Vec<String>>>,
    }

    impl Embedder for RecordingEmbedder {
        fn embed<'a>(
            &'a self,
            inputs: &'a [String],
        ) -> Pin<Box<dyn Future<Output = Result<Vec<Vec<f32>>, EmbeddingClientError>> + Send + 'a>>
        {
            Box::pin(async move {
                self.inputs.lock().unwrap().extend(inputs.iter().cloned());
                Ok(inputs
                    .iter()
                    .map(|text| {
                        let mut seed = 0u32;
                        for byte in text.bytes() {
                            seed = seed.wrapping_mul(31).wrapping_add(u32::from(byte));
                        }
                        (0..EMBEDDING_DIMENSIONS)
                            .map(|i| ((seed >> (i % 16)) & 0xff) as f32 / 255.0 - 0.5)
                            .collect()
                    })
                    .collect())
            })
        }
    }

    /// R1-03 regression: out-of-order / concurrent edit race where rev1
    /// finishes inference and attempts upsert + prune + CompleteEmbed AFTER
    /// rev2 has already succeeded. rev1 must fail with StaleJob, transition to
    /// superseded, and leave rev2 intact as the sole vector row (count == 1).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_03_out_of_order_rev1_completion_after_rev2_leaves_rev2_intact() {
        let fixture = Fixture::new_async("r1-03-out-of-order").await;
        let (memory, _) = fixture.create("revision one body for race").await;
        let principal = fixture.principal().await;
        let space = fixture.identity.space_key();
        let index = VectorIndex::new(fixture.vector_root());

        // Claim rev1 and load its text, simulating a worker paused in inference.
        let rev1_job = match fixture
            .service
            .indexing(
                &principal,
                IndexingCommand::Claim {
                    space_key: space.clone(),
                    limit: 1,
                    lease_seconds: LEASE_SECONDS,
                },
            )
            .await
            .expect("claim rev1")
        {
            IndexingResponse::Claimed(mut jobs) => jobs.pop().expect("rev1 job"),
            other => panic!("expected Claimed {other:?}"),
        };
        let rev1_lease = rev1_job.lease_id.clone().expect("rev1 lease");
        match fixture
            .service
            .indexing(
                &principal,
                IndexingCommand::LoadForEmbed {
                    job_key: rev1_job.job_key.clone(),
                    lease_id: rev1_lease.clone(),
                },
            )
            .await
            .expect("load rev1")
        {
            IndexingResponse::Loaded { .. } => {}
            other => panic!("expected Loaded {other:?}"),
        }

        // Concurrently edit memory to rev2 and drain rev2 to Succeeded.
        let Response::Document(doc1) = fixture
            .service
            .memory(
                &fixture.session,
                Request::Read {
                    memory: memory.clone(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected Document");
        };
        fixture
            .publish(Change::Edit {
                memory: memory.clone(),
                expected: doc1.integrity().unwrap(),
                draft: Fixture::draft("revision two body wins race"),
            })
            .await;

        let fake = FakeEmbedder::default();
        drain_once_for_test(&fixture.service, &fake, &index, &fixture.identity).await;

        let (rev2, rev2_hash) = fixture.hash_of(&memory).await;
        assert_eq!(rev2, 2);
        let rev2_vector_id = fixture.identity.vector_id(&memory, rev2, &rev2_hash);
        assert_eq!(
            index
                .count(principal.namespace(), &space)
                .await
                .expect("count after rev2"),
            1
        );

        // Now the lagging rev1 worker finishes inference and runs upsert ->
        // delete_memory_older_than(rev1) -> CompleteEmbed(rev1) -> StaleJob cleanup.
        fixture
            .upsert_vector(
                &index,
                principal.namespace(),
                &memory,
                rev1_job.revision,
                &rev1_job.content_hash,
                normalize(&basis(1)),
            )
            .await;
        index
            .delete_memory_older_than(
                principal.namespace(),
                &space,
                &memory,
                rev1_job.revision,
                &rev1_job.job_key,
            )
            .await
            .expect("lagging rev1 prune must not fail or delete rev2");

        let complete_err = fixture
            .service
            .indexing(
                &principal,
                IndexingCommand::CompleteEmbed {
                    job_key: rev1_job.job_key.clone(),
                    lease_id: rev1_lease,
                    space_key: space.clone(),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(complete_err, IndexingError::StaleJob);

        // Worker cleans up its just-written stale rev1 vector on StaleJob.
        index
            .delete_vector(principal.namespace(), &space, &rev1_job.job_key)
            .await
            .expect("delete stale rev1 vector");

        // rev2 must survive intact as the sole vector row, and rev1 is superseded.
        let status = fixture.status().await;
        assert_eq!(status.counts.superseded, 1);
        assert_eq!(status.counts.running, 0);
        assert_eq!(status.counts.succeeded, 1);
        assert_eq!(
            index
                .count(principal.namespace(), &space)
                .await
                .expect("final count"),
            1
        );
        let hits = index
            .search(
                principal.namespace(),
                &space,
                EMBEDDING_DIMENSIONS,
                &vec![0.0; EMBEDDING_DIMENSIONS],
                10,
            )
            .await
            .expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].revision, 2);
        assert_eq!(hits[0].vector_id, rev2_vector_id);
    }

    /// R1-03 regression: replaying CompleteEmbed(rev1) after rev2 succeeded
    /// must fail with StaleJob (never Ok(Done)) and never delete rev2;
    /// replaying CompleteEmbed(rev2) with a wrong lease fails with StaleJob,
    /// while replaying with the completing lease converges idempotently.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_03_complete_embed_replay_rejects_stale_rev1_and_converges_current_rev2() {
        let fixture = Fixture::new_async("r1-03-replay").await;
        let (memory, _) = fixture.create("replay rev1 body").await;
        let principal = fixture.principal().await;
        let space = fixture.identity.space_key();
        let index = VectorIndex::new(fixture.vector_root());

        // Claim and complete rev1 explicitly so we retain rev1's completing lease.
        let rev1_job = match fixture
            .service
            .indexing(
                &principal,
                IndexingCommand::Claim {
                    space_key: space.clone(),
                    limit: 1,
                    lease_seconds: LEASE_SECONDS,
                },
            )
            .await
            .expect("claim rev1")
        {
            IndexingResponse::Claimed(mut jobs) => jobs.pop().expect("rev1 job"),
            other => panic!("expected Claimed {other:?}"),
        };
        let rev1_lease = rev1_job.lease_id.clone().expect("rev1 lease");
        fixture
            .upsert_vector(
                &index,
                principal.namespace(),
                &memory,
                rev1_job.revision,
                &rev1_job.content_hash,
                normalize(&basis(0)),
            )
            .await;
        assert_eq!(
            fixture
                .service
                .indexing(
                    &principal,
                    IndexingCommand::CompleteEmbed {
                        job_key: rev1_job.job_key.clone(),
                        lease_id: rev1_lease.clone(),
                        space_key: space.clone(),
                    },
                )
                .await,
            Ok(IndexingResponse::Done)
        );

        // Edit to rev2, claim and complete rev2 explicitly so we retain rev2's lease.
        let Response::Document(doc1) = fixture
            .service
            .memory(
                &fixture.session,
                Request::Read {
                    memory: memory.clone(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected Document");
        };
        fixture
            .publish(Change::Edit {
                memory: memory.clone(),
                expected: doc1.integrity().unwrap(),
                draft: Fixture::draft("replay rev2 body"),
            })
            .await;

        let rev2_job = match fixture
            .service
            .indexing(
                &principal,
                IndexingCommand::Claim {
                    space_key: space.clone(),
                    limit: 1,
                    lease_seconds: LEASE_SECONDS,
                },
            )
            .await
            .expect("claim rev2")
        {
            IndexingResponse::Claimed(mut jobs) => jobs.pop().expect("rev2 job"),
            other => panic!("expected Claimed {other:?}"),
        };
        let rev2_lease = rev2_job.lease_id.clone().expect("rev2 lease");
        fixture
            .upsert_vector(
                &index,
                principal.namespace(),
                &memory,
                rev2_job.revision,
                &rev2_job.content_hash,
                normalize(&basis(1)),
            )
            .await;
        index
            .delete_memory_older_than(
                principal.namespace(),
                &space,
                &memory,
                rev2_job.revision,
                &rev2_job.job_key,
            )
            .await
            .expect("prune rev1");
        assert_eq!(
            fixture
                .service
                .indexing(
                    &principal,
                    IndexingCommand::CompleteEmbed {
                        job_key: rev2_job.job_key.clone(),
                        lease_id: rev2_lease.clone(),
                        space_key: space.clone(),
                    },
                )
                .await,
            Ok(IndexingResponse::Done)
        );

        // Replaying CompleteEmbed(rev1) after rev2 succeeded MUST fail StaleJob!
        assert_eq!(
            fixture
                .service
                .indexing(
                    &principal,
                    IndexingCommand::CompleteEmbed {
                        job_key: rev1_job.job_key.clone(),
                        lease_id: rev1_lease,
                        space_key: space.clone(),
                    },
                )
                .await,
            Err(IndexingError::StaleJob),
            "replayed CompleteEmbed(rev1) must never return Ok(Done) after rev2 succeeded"
        );

        // Replaying CompleteEmbed(rev2) with a mismatched lease fails StaleJob.
        assert_eq!(
            fixture
                .service
                .indexing(
                    &principal,
                    IndexingCommand::CompleteEmbed {
                        job_key: rev2_job.job_key.clone(),
                        lease_id: "forged-or-old-lease".to_owned(),
                        space_key: space.clone(),
                    },
                )
                .await,
            Err(IndexingError::StaleJob)
        );

        // Replaying CompleteEmbed(rev2) with matching completing lease converges idempotently.
        assert_eq!(
            fixture
                .service
                .indexing(
                    &principal,
                    IndexingCommand::CompleteEmbed {
                        job_key: rev2_job.job_key.clone(),
                        lease_id: rev2_lease,
                        space_key: space.clone(),
                    },
                )
                .await,
            Ok(IndexingResponse::Done)
        );

        assert_eq!(
            index
                .count(principal.namespace(), &space)
                .await
                .expect("count"),
            1
        );
        let hits = index
            .search(
                principal.namespace(),
                &space,
                EMBEDDING_DIMENSIONS,
                &basis(1),
                5,
            )
            .await
            .expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].revision, 2);
        assert_eq!(hits[0].vector_id, rev2_job.job_key);
    }

    /// R1-03 regression: when an orphaned rev1 vector exists alongside rev2 in
    /// LanceDB (vector_count == 2 > ready_heads == 1), startup reconciliation
    /// sweeps the space, resets ONLY the active rev2 head via RebuildMissing,
    /// converges to count == 1 at rev2, and never re-embeds historical rev1.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_03_restart_recovery_sweeps_orphaned_rev1_and_never_reembeds_history() {
        let fixture = Fixture::new_async("r1-03-orphan-restart").await;
        let (memory, _) = fixture.create("historical rev1 sentinel text").await;
        let principal = fixture.principal().await;
        let space = fixture.identity.space_key();
        let index = VectorIndex::new(fixture.vector_root());

        // Index rev1 and capture its hash.
        let initial_embedder = FakeEmbedder::default();
        drain_once_for_test(
            &fixture.service,
            &initial_embedder,
            &index,
            &fixture.identity,
        )
        .await;
        let (rev1, rev1_hash) = fixture.hash_of(&memory).await;
        assert_eq!(rev1, 1);

        // Edit to rev2 and index rev2.
        let Response::Document(doc1) = fixture
            .service
            .memory(
                &fixture.session,
                Request::Read {
                    memory: memory.clone(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected Document");
        };
        fixture
            .publish(Change::Edit {
                memory: memory.clone(),
                expected: doc1.integrity().unwrap(),
                draft: Fixture::draft("current rev2 sentinel text"),
            })
            .await;
        drain_once_for_test(
            &fixture.service,
            &initial_embedder,
            &index,
            &fixture.identity,
        )
        .await;
        let (rev2, rev2_hash) = fixture.hash_of(&memory).await;
        assert_eq!(rev2, 2);
        let rev2_vector_id = fixture.identity.vector_id(&memory, rev2, &rev2_hash);
        assert_eq!(
            index
                .count(principal.namespace(), &space)
                .await
                .expect("count before orphan injection"),
            1
        );

        // Inject an orphaned rev1 vector alongside rev2 (simulating crash residue).
        fixture
            .upsert_vector(
                &index,
                principal.namespace(),
                &memory,
                rev1,
                &rev1_hash,
                normalize(&basis(0)),
            )
            .await;
        assert_eq!(
            index
                .count(principal.namespace(), &space)
                .await
                .expect("count with orphan"),
            2,
            "orphaned rev1 row present alongside rev2"
        );

        // Restart recovery via fresh worker drain.
        let recovery_embedder = RecordingEmbedder::default();
        let recorded = recovery_embedder.inputs.clone();
        drain_once_for_test(
            &fixture.service,
            &recovery_embedder,
            &index,
            &fixture.identity,
        )
        .await;

        assert_eq!(
            index
                .count(principal.namespace(), &space)
                .await
                .expect("count after restart recovery"),
            1,
            "restart recovery converged to exactly one active-head vector"
        );
        let hits = index
            .search(
                principal.namespace(),
                &space,
                EMBEDDING_DIMENSIONS,
                &vec![0.0; EMBEDDING_DIMENSIONS],
                10,
            )
            .await
            .expect("search after recovery");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].revision, 2);
        assert_eq!(hits[0].vector_id, rev2_vector_id);

        let embedded_texts = recorded.lock().unwrap().clone();
        assert_eq!(
            embedded_texts.len(),
            1,
            "only the active head rev2 was re-embedded, never historical rev1"
        );
        assert!(embedded_texts[0].contains("current rev2 sentinel text"));
        assert!(!embedded_texts[0].contains("historical rev1 sentinel text"));

        match fixture
            .service
            .indexing(
                &principal,
                IndexingCommand::SemanticReadiness {
                    space_key: space.clone(),
                },
            )
            .await
            .expect("readiness")
        {
            IndexingResponse::SemanticReadiness {
                active_heads,
                ready_heads,
            } => {
                assert_eq!(active_heads, 1);
                assert_eq!(ready_heads, 1);
            }
            other => panic!("expected SemanticReadiness {other:?}"),
        }
    }

    /// R1-03 regression: one orphaned vector plus one missing vector leaves the
    /// row count equal to the ready-head count. Startup must compare vector
    /// identities, or the missing memory stays unsearchable with no signal.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_03_restart_recovery_detects_orphan_and_missing_vector_at_equal_counts() {
        let fixture = Fixture::new_async("r1-03-equal-counts").await;
        let (kept, _) = fixture.create("memory whose vector survives").await;
        let (lost, _) = fixture.create("memory whose vector is lost").await;
        let principal = fixture.principal().await;
        let space = fixture.identity.space_key();
        let index = VectorIndex::new(fixture.vector_root());
        let embedder = FakeEmbedder::default();
        drain_once_for_test(&fixture.service, &embedder, &index, &fixture.identity).await;

        let mut expected = Vec::new();
        for memory in [&kept, &lost] {
            let (revision, hash) = fixture.hash_of(memory).await;
            expected.push(fixture.identity.vector_id(memory, revision, &hash));
        }
        let (_, lost_hash) = fixture.hash_of(&lost).await;
        index
            .delete_vector(principal.namespace(), &space, &expected[1])
            .await
            .expect("lose one current vector");
        // Same memory at a revision that is not its head: an orphan.
        fixture
            .upsert_vector(
                &index,
                principal.namespace(),
                &lost,
                99,
                &lost_hash,
                normalize(&basis(0)),
            )
            .await;
        assert_eq!(
            index.count(principal.namespace(), &space).await.unwrap(),
            2,
            "precondition: the row count alone looks healthy"
        );

        drain_once_for_test(&fixture.service, &embedder, &index, &fixture.identity).await;

        let mut actual: Vec<String> = index
            .load_records(principal.namespace(), &space, 10)
            .await
            .expect("records")
            .into_iter()
            .map(|record| record.vector_id)
            .collect();
        actual.sort();
        expected.sort();
        assert_eq!(actual, expected);
    }
}
