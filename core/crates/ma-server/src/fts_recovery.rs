//! Bounded, idempotent background FTS5 index recovery (MA-INDEX-R1).
//!
//! Runs in the async server layer independently of the optional `vector-index`
//! feature and AI worker configuration. Uses only the server-owned
//! [`IndexingPrincipal`] capability: never touches canonical Markdown for
//! writes, never bypasses authorization or revocation, and serializes through
//! the single owning repository worker.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ma_storage::personal::DEFAULT_FTS_RECOVERY_BATCH;
use ma_storage::{
    IndexingCommand, IndexingError, IndexingPrincipal, IndexingResponse, PersonalRepositoryService,
};

/// Active step interval while a multi-batch recovery still has remaining work.
const ACTIVE_STEP_DELAY: Duration = Duration::from_millis(25);
/// Idle poll interval when no wake signal arrives.
const IDLE_POLL: Duration = Duration::from_secs(2);
/// Periodic safety recheck interval for repositories already verified clean.
const PERIODIC_RECHECK: Duration = Duration::from_secs(60);

struct CleanState {
    last_seen_gen: u64,
    verified_at: Instant,
}

enum StepOutcome {
    /// Overlay is installed, consistent, and has zero remaining work.
    Clean,
    /// Additional bounded recovery batches remain.
    MoreWork,
    /// Not verified clean (e.g., integrity false with zero remaining); recheck next pass.
    NotClean,
}

async fn wait_or_wake(service: &PersonalRepositoryService, stop: &AtomicBool, duration: Duration) {
    if stop.load(Ordering::SeqCst) {
        return;
    }
    let notifier = service.fts_recovery_notifier();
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

async fn recover_step(
    service: &PersonalRepositoryService,
    principal: &IndexingPrincipal,
    max_documents: usize,
) -> Result<StepOutcome, IndexingError> {
    let repo_id = principal.repository_id();
    let result = service
        .indexing(principal, IndexingCommand::RecoverFts { max_documents })
        .await;
    match result {
        Ok(IndexingResponse::FtsRecovered(report)) => {
            service.set_fts_recovering(repo_id, report.remaining > 0);
            if report.remaining > 0 {
                Ok(StepOutcome::MoreWork)
            } else if report.installed && report.integrity {
                Ok(StepOutcome::Clean)
            } else {
                Ok(StepOutcome::NotClean)
            }
        }
        Ok(_) => {
            service.set_fts_recovering(repo_id, false);
            Ok(StepOutcome::NotClean)
        }
        Err(error) => {
            service.set_fts_recovering(repo_id, false);
            Err(error)
        }
    }
}

/// Runs one bounded recovery step for a single principal.
/// Returns `true` when additional bounded batches remain.
pub async fn recover_once(
    service: &PersonalRepositoryService,
    principal: &IndexingPrincipal,
    max_documents: usize,
) -> Result<bool, IndexingError> {
    Ok(matches!(
        recover_step(service, principal, max_documents).await?,
        StepOutcome::MoreWork
    ))
}

/// Bounded, idempotent background FTS5 recovery loop.
///
/// Wakes immediately when `PersonalRepositoryService::notify_fts_recovery`
/// fires (new repository observed, missing/corrupt FTS detected on search or
/// index status) and otherwise skips already-verified clean repositories until
/// either the wake generation advances or `PERIODIC_RECHECK` elapses, avoiding
/// repetitive worker lock contention on healthy repositories.
pub async fn run_fts_recovery_loop(
    service: Arc<PersonalRepositoryService>,
    stop: Arc<AtomicBool>,
    batch_size: usize,
) {
    run_fts_recovery_loop_with_intervals(service, stop, batch_size, IDLE_POLL, PERIODIC_RECHECK)
        .await;
}

async fn run_fts_recovery_loop_with_intervals(
    service: Arc<PersonalRepositoryService>,
    stop: Arc<AtomicBool>,
    batch_size: usize,
    idle_poll: Duration,
    periodic_recheck: Duration,
) {
    let mut clean: HashMap<String, CleanState> = HashMap::new();
    while !stop.load(Ordering::SeqCst) {
        let current_gen = service.fts_recovery_generation();
        let principals = service.known_indexing_principals();
        if principals.is_empty() {
            wait_or_wake(&service, &stop, idle_poll).await;
            continue;
        }
        let mut any_remaining = false;
        for principal in principals {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let repo_id = principal.repository_id().to_owned();
            if let Some(state) = clean.get(&repo_id) {
                if state.last_seen_gen == current_gen
                    && state.verified_at.elapsed() < periodic_recheck
                {
                    continue;
                }
            }
            // Capture generation BEFORE running recovery so any wake arriving
            // concurrently during recover_step guarantees a follow-up check.
            let observed_gen = service.fts_recovery_generation();
            match recover_step(&service, &principal, batch_size).await {
                Ok(StepOutcome::Clean) => {
                    clean.insert(
                        repo_id,
                        CleanState {
                            last_seen_gen: observed_gen,
                            verified_at: Instant::now(),
                        },
                    );
                }
                Ok(StepOutcome::MoreWork) => {
                    clean.remove(&repo_id);
                    any_remaining = true;
                }
                Ok(StepOutcome::NotClean) => {
                    clean.remove(&repo_id);
                }
                Err(IndexingError::StaleGeneration) => {
                    clean.remove(&repo_id);
                    if let Ok(refreshed) = service.refresh_indexing_principal(&principal).await {
                        let retry_gen = service.fts_recovery_generation();
                        match recover_step(&service, &refreshed, batch_size).await {
                            Ok(StepOutcome::Clean) => {
                                clean.insert(
                                    repo_id,
                                    CleanState {
                                        last_seen_gen: retry_gen,
                                        verified_at: Instant::now(),
                                    },
                                );
                            }
                            Ok(StepOutcome::MoreWork) => any_remaining = true,
                            _ => {}
                        }
                    }
                }
                Err(IndexingError::Revoked) => {
                    clean.remove(&repo_id);
                    // Owner revoked indexing authority: fail closed and do not retry.
                }
                Err(_) => {
                    clean.remove(&repo_id);
                    // Transient or worker busy; retry on next bounded poll.
                }
            }
        }
        let delay = if any_remaining {
            ACTIVE_STEP_DELAY
        } else {
            idle_poll
        };
        wait_or_wake(&service, &stop, delay).await;
    }
}

/// Starts the background FTS5 recovery worker for a standalone runtime.
pub fn start_fts_recovery_worker(
    service: Arc<PersonalRepositoryService>,
    stop: Arc<AtomicBool>,
) -> Option<tokio::task::JoinHandle<()>> {
    if tokio::runtime::Handle::try_current().is_err() {
        return None;
    }
    Some(tokio::spawn(async move {
        run_fts_recovery_loop(service, stop, DEFAULT_FTS_RECOVERY_BATCH).await;
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{initialize_local_deployment, AuthConfig, CookieMode};
    use crate::personal_api::{execute_index_status, execute_search, Actor, SearchRequest};
    use crate::standalone::StandaloneState;
    use ma_identity::{
        approval_store::{Choice, Command, Outcome},
        DeploymentRoot, PasswordAuthority,
    };
    use ma_storage::personal::{Change, Draft, IndexMaintenance, Request, Response, SearchMode};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;
    use std::time::{SystemTime, UNIX_EPOCH};

    const AUDIENCE: &str = "memory-atlas-fts-recovery-test";
    const EMAIL: &str = "r1-bg@example.com";
    const PASSWORD: &str = "StrongPass!12345";

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let base = std::env::temp_dir().join("ma-fts-rec-tests");
            std::fs::create_dir_all(&base).expect("create fts test base dir");
            for _ in 0..64 {
                let stamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|duration| duration.as_nanos())
                    .unwrap_or(0);
                let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
                let candidate =
                    base.join(format!("{tag}-{}-{stamp:x}-{seq:x}", std::process::id()));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => return Self(candidate),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("create fts temp dir: {error}"),
                }
            }
            panic!("could not create unique fts temp dir after 64 attempts");
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn deployment_for(dir: &TempDir) -> DeploymentRoot {
        DeploymentRoot::for_test_with_audience(&dir.0, AUDIENCE)
    }

    fn auth_config() -> AuthConfig {
        AuthConfig::new(
            CookieMode::LoopbackHttp,
            vec!["http://127.0.0.1:9013".to_owned()],
            Vec::new(),
            16 * 1024,
            AUDIENCE,
        )
        .expect("auth config")
    }

    #[tokio::test]
    async fn background_fts_recovery_heals_invalidated_index_and_reconciles_api_status() {
        let dir = TempDir::new("auto-heal");
        let deployment = deployment_for(&dir);
        initialize_local_deployment(&deployment, "Owner", EMAIL, PASSWORD, None)
            .expect("initialize");
        let authority = Arc::new(PasswordAuthority::open(&deployment).unwrap());
        let issued = authority.login(EMAIL, PASSWORD, None, AUDIENCE).unwrap();
        let session = issued.secret().clone();

        let standalone =
            Arc::new(StandaloneState::new(deployment, authority, auth_config()).unwrap());
        standalone.start_fts_recovery_worker();
        let service = standalone.repository_service();
        service
            .provision_personal_repository(&session)
            .await
            .unwrap();

        // Publish one memory; provisioning already installed FTS5.
        let review = match service
            .memory(
                &session,
                Request::Prepare(Change::Create {
                    project: None,
                    draft: Draft {
                        title: "Recovery Decision".into(),
                        summary: "Background FTS recovery".into(),
                        content: "FTS5 auto recovery verification token bghealtoken".into(),
                        knowledge_type: "decision".into(),
                        importance: "high".into(),
                        confidence: 0.9,
                        tags: vec!["index".into()],
                        ..Draft::default()
                    },
                }),
            )
            .await
            .unwrap()
        {
            Response::Prepared(r) => r,
            _ => panic!("expected Prepared"),
        };
        let mut candidate = review.candidate();
        candidate.action = Choice::Approve;
        let Outcome::Presented(prompt) = service
            .approval(&session, Command::Present(candidate))
            .await
            .unwrap()
        else {
            panic!("expected prompt");
        };
        let Outcome::Committed(decided) = service
            .approval(
                &session,
                Command::Decide {
                    prompt,
                    request: ma_storage::new_uuid7(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected committed");
        };
        service
            .memory(
                &session,
                Request::Publish {
                    review,
                    operation: decided.operation,
                },
            )
            .await
            .unwrap();

        // Verify reconciled API/MCP index status: documents=1, indexed=1, readiness="ready".
        let api_state = standalone.personal_api_state();
        let status = execute_index_status(&api_state, Actor::Owner(&session))
            .await
            .unwrap();
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["installed"], true);
        assert_eq!(json["integrity"], true);
        assert_eq!(json["documents"], 1);
        assert_eq!(json["indexed"], 1);
        assert_eq!(json["stale"], 0);
        assert_eq!(json["readiness"], "ready");

        // Drop FTS5 overlay to simulate missing index, then trigger status/search wake.
        service
            .memory(
                &session,
                Request::MaintainIndex(IndexMaintenance::Invalidate),
            )
            .await
            .unwrap();
        let _ = execute_index_status(&api_state, Actor::Owner(&session)).await;

        // Wait boundedly for background worker to heal automatically without manual Rebuild.
        let mut healed = false;
        for _ in 0..60 {
            let view = execute_index_status(&api_state, Actor::Owner(&session))
                .await
                .unwrap();
            let v = serde_json::to_value(&view).unwrap();
            if v["installed"] == true
                && v["integrity"] == true
                && v["documents"] == 1
                && v["indexed"] == 1
                && v["readiness"] == "ready"
            {
                healed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            healed,
            "background FTS5 worker must automatically recover invalidated overlay"
        );

        let hits = execute_search(
            &api_state,
            Actor::Owner(&session),
            SearchRequest {
                query: "bghealtoken".into(),
                mode: Some(SearchMode::Keyword),
                workspace: None,
                project_id: None,
                include_shared: false,
                knowledge_type: None,
                importance: None,
                tags: None,
                limit: Some(5),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            serde_json::to_value(&hits).unwrap()["results"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(standalone.shutdown().await);
    }

    /// R1-04 regression: when FTS is healthy and no wake signal arrives, the
    /// background loop skips repeated repository scans across idle ticks
    /// (zero worker lock contention), yet wakes and heals immediately when
    /// FTS is invalidated and notified.
    #[tokio::test]
    async fn healthy_fts_loop_stays_idle_without_wake_and_heals_immediately_on_invalidation() {
        let dir = TempDir::new("idle-no-contention");
        let deployment = deployment_for(&dir);
        initialize_local_deployment(&deployment, "Owner", EMAIL, PASSWORD, None)
            .expect("initialize");
        let authority = Arc::new(PasswordAuthority::open(&deployment).unwrap());
        let issued = authority.login(EMAIL, PASSWORD, None, AUDIENCE).unwrap();
        let session = issued.secret().clone();

        let standalone =
            Arc::new(StandaloneState::new(deployment, authority, auth_config()).unwrap());
        let service = standalone.repository_service();
        service
            .provision_personal_repository(&session)
            .await
            .unwrap();

        // Publish one memory so the repository has active canonical content.
        let review = match service
            .memory(
                &session,
                Request::Prepare(Change::Create {
                    project: None,
                    draft: Draft {
                        title: "Idle Contention Check".into(),
                        summary: "Verify healthy FTS does not rescan every idle tick".into(),
                        content: "Healthy index token idlecheckneedle".into(),
                        knowledge_type: "decision".into(),
                        importance: "high".into(),
                        confidence: 0.9,
                        tags: vec!["fts".into()],
                        ..Draft::default()
                    },
                }),
            )
            .await
            .unwrap()
        {
            Response::Prepared(r) => r,
            _ => panic!("expected Prepared"),
        };
        let mut candidate = review.candidate();
        candidate.action = Choice::Approve;
        let Outcome::Presented(prompt) = service
            .approval(&session, Command::Present(candidate))
            .await
            .unwrap()
        else {
            panic!("expected prompt");
        };
        let Outcome::Committed(decided) = service
            .approval(
                &session,
                Command::Decide {
                    prompt,
                    request: ma_storage::new_uuid7(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected committed");
        };
        service
            .memory(
                &session,
                Request::Publish {
                    review,
                    operation: decided.operation,
                },
            )
            .await
            .unwrap();

        // Sample worker_other BEFORE spawning the recovery loop so the initial
        // clean verification pass cannot race ahead of our baseline snapshot.
        let before_initial = service.diagnostics().worker_other.count;
        let stop = Arc::new(AtomicBool::new(false));
        let loop_task = tokio::spawn(run_fts_recovery_loop_with_intervals(
            service.clone(),
            stop.clone(),
            DEFAULT_FTS_RECOVERY_BATCH,
            Duration::from_millis(40),
            PERIODIC_RECHECK,
        ));

        // Wait for the initial clean verification pass to execute once.
        let deadline = Instant::now() + Duration::from_secs(5);
        while service.diagnostics().worker_other.count == before_initial {
            assert!(
                Instant::now() < deadline,
                "initial FTS clean verification never ran"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Let any in-flight tick settle, then sample worker_other count across
        // ~8 idle timer ticks (350ms / 40ms). Healthy repo must incur ZERO extra scans.
        tokio::time::sleep(Duration::from_millis(60)).await;
        let baseline_worker_other = service.diagnostics().worker_other.count;
        tokio::time::sleep(Duration::from_millis(350)).await;
        let after_idle_ticks = service.diagnostics().worker_other.count;
        assert_eq!(
            after_idle_ticks, baseline_worker_other,
            "healthy FTS repository must not be rescanned on idle timer ticks"
        );

        // Now invalidate FTS and trigger a wake via index status: recovery
        // must wake immediately (well before PERIODIC_RECHECK) and heal.
        service
            .memory(
                &session,
                Request::MaintainIndex(IndexMaintenance::Invalidate),
            )
            .await
            .unwrap();
        let api_state = standalone.personal_api_state();
        let _ = execute_index_status(&api_state, Actor::Owner(&session)).await;

        let heal_deadline = Instant::now() + Duration::from_secs(5);
        let mut healed = false;
        while Instant::now() < heal_deadline {
            let view = execute_index_status(&api_state, Actor::Owner(&session))
                .await
                .unwrap();
            let v = serde_json::to_value(&view).unwrap();
            if v["installed"] == true
                && v["integrity"] == true
                && v["documents"] == 1
                && v["indexed"] == 1
                && v["readiness"] == "ready"
            {
                healed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            healed,
            "background FTS loop must wake and heal immediately on invalidation"
        );

        stop.store(true, Ordering::SeqCst);
        service.notify_fts_recovery();
        let _ = tokio::time::timeout(Duration::from_secs(5), loop_task).await;
        assert!(standalone.shutdown().await);
    }
}
