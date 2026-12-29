//! Standalone personal server runtime (MVP-02A).
//!
//! Composes the existing SQLite-backed authentication surface with the
//! personal repository service and a payload-free health surface. This path
//! never reads `DATABASE_URL`, never builds a PostgreSQL pool, runs no
//! migrations and performs no network access beyond its own listener.
//!
//! The legacy PostgreSQL runtime in [`crate::runtime`] stays separate and is
//! not modified or bypassed by this module.

use std::future::Future;
use std::net::SocketAddr;
#[cfg(feature = "vector-index")]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ma_identity::{DeploymentRoot, PasswordAuthority};
use ma_storage::{PersonalRepositoryService, RepositoryAccessError};
use tokio::net::TcpListener;

use crate::auth::{router as auth_router, AuthConfig, AuthState};
use crate::health::{standalone_health_router, StandaloneHealthState};
use crate::personal_api::{self, PersonalApiState};

/// One standalone runtime: a single identity authority shared by the
/// authentication surface and the personal repository service.
pub struct StandaloneState {
    repository: Arc<PersonalRepositoryService>,
    auth: AuthState,
    serving: Arc<AtomicBool>,
    /// MVP-03B background indexing worker stop flag and task handle.
    indexing_stop: Arc<AtomicBool>,
    indexing_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// MA-INDEX-R1 background FTS5 recovery worker stop flag and task handle.
    fts_recovery_stop: Arc<AtomicBool>,
    fts_recovery_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    #[cfg(feature = "vector-index")]
    deployment_path: PathBuf,
    /// Semantic-read dependencies (MVP-03C), built only when the
    /// `vector-index` feature and worker environment configuration are
    /// both present, under the same vector root as the indexer.
    #[cfg(feature = "vector-index")]
    semantic_deps: Option<Arc<crate::personal_api::SemanticDeps>>,
}

impl StandaloneState {
    /// Builds the standalone composition for one deployment.
    ///
    /// The authority must already be opened for this exact deployment. This
    /// constructor resolves no session, opens no repository and performs no
    /// database I/O beyond starting the repository supervisor thread.
    pub fn new(
        deployment: DeploymentRoot,
        authority: Arc<PasswordAuthority>,
        config: AuthConfig,
    ) -> Result<Self, RepositoryAccessError> {
        #[cfg(feature = "vector-index")]
        let deployment_path = deployment.path().to_path_buf();
        #[cfg(feature = "vector-index")]
        let semantic_deps =
            crate::personal_api::SemanticDeps::from_env(deployment_path.join("vector-index"));
        let repository = Arc::new(PersonalRepositoryService::new(
            deployment,
            authority.clone(),
        )?);
        Ok(Self {
            repository,
            auth: AuthState::new(authority, config),
            serving: Arc::new(AtomicBool::new(true)),
            indexing_stop: Arc::new(AtomicBool::new(false)),
            indexing_task: Mutex::new(None),
            fts_recovery_stop: Arc::new(AtomicBool::new(false)),
            fts_recovery_task: Mutex::new(None),
            #[cfg(feature = "vector-index")]
            deployment_path,
            #[cfg(feature = "vector-index")]
            semantic_deps,
        })
    }

    /// The personal API state over the same repository service and
    /// semantic dependencies the HTTP router uses (MA-MVP-C). The MCP
    /// endpoint shares this composition in-process (MA-MCP-READY R1).
    pub fn personal_api_state(&self) -> PersonalApiState {
        let state = PersonalApiState::new(self.repository.clone(), self.auth.clone());
        #[cfg(feature = "vector-index")]
        let state = state.with_semantic_deps(self.semantic_deps.clone());
        state
    }

    /// The repository service owned by this runtime (MA-MVP-C).
    pub fn repository_service(&self) -> Arc<PersonalRepositoryService> {
        self.repository.clone()
    }

    /// Whether the runtime still accepts work. Readiness reports false during
    /// drain and after shutdown.
    pub fn is_serving(&self) -> bool {
        self.serving.load(Ordering::SeqCst)
    }

    /// Starts the MVP-03B indexing worker when the `vector-index`
    /// feature is compiled and AI worker configuration is present in the
    /// environment. Without either, no worker runs and nothing changes
    /// (IDX-08/09). Must be called from an async context.
    fn start_indexing_worker_if_configured(&self) {
        #[cfg(feature = "vector-index")]
        {
            if tokio::runtime::Handle::try_current().is_err() {
                return;
            }
            let handle = crate::indexing_worker::start_indexing_worker(
                self.repository.clone(),
                self.deployment_path.join("vector-index"),
                self.indexing_stop.clone(),
            );
            if let Ok(mut slot) = self.indexing_task.lock() {
                *slot = handle;
            }
        }
    }

    /// Starts the MA-INDEX-R1 background FTS5 recovery worker. Runs
    /// independently of `vector-index` and AI worker settings so missing,
    /// stale or damaged keyword overlays always recover safely.
    pub fn start_fts_recovery_worker(&self) {
        if let Ok(mut slot) = self.fts_recovery_task.lock() {
            if slot.is_some() {
                return;
            }
            *slot = crate::fts_recovery::start_fts_recovery_worker(
                self.repository.clone(),
                self.fts_recovery_stop.clone(),
            );
        }
    }

    /// Stops the repository runtime. Returns true only when every worker
    /// released its resources within the shared target. Idempotent. The
    /// indexing worker stops claiming first and drains boundedly; its
    /// unfinished leases expire in the ledger and are reclaimed later.
    pub async fn shutdown(&self) -> bool {
        self.serving.store(false, Ordering::SeqCst);
        self.indexing_stop.store(true, Ordering::SeqCst);
        self.fts_recovery_stop.store(true, Ordering::SeqCst);
        self.repository.notify_fts_recovery();
        let fts_task = self
            .fts_recovery_task
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(task) = fts_task {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), task).await;
        }
        let task = self
            .indexing_task
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(task) = task {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), task).await;
        }
        self.repository.shutdown().await
    }
}

/// The standalone router: the unchanged authentication surface, the versioned
/// personal REST API, the in-process MCP endpoint (MA-MCP-READY R1) and
/// public health routes. No PostgreSQL-backed route family is merged.
///
/// `/mcp` shares this process, this repository service and this one
/// identity authority, so MCP and the web API run simultaneously with a
/// single accounts writer. The MCP router is merged outside the personal
/// API router and therefore outside its cookie/CSRF `transport_guard`:
/// bearer-token clients authenticate inside the MCP handler instead.
pub fn router(state: &Arc<StandaloneState>) -> axum::Router {
    let personal_state = PersonalApiState::new(state.repository.clone(), state.auth.clone());
    #[cfg(feature = "vector-index")]
    let personal_state = personal_state.with_semantic_deps(state.semantic_deps.clone());
    let mcp = crate::mcp::router(personal_state.clone());
    let personal = personal_api::router(personal_state);
    auth_router(state.auth.clone())
        .merge(mcp)
        .merge(personal)
        .merge(standalone_health_router(StandaloneHealthState::new(
            state.repository.clone(),
            state.serving.clone(),
        )))
        .fallback(not_found)
}

/// The standalone 404 envelope. Fixed literals only.
async fn not_found() -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        axum::http::StatusCode::NOT_FOUND,
        axum::Json(serde_json::json!({
            "error": "not_found",
            "message": "Route not found"
        })),
    )
        .into_response()
}

/// Serves the standalone router until `shutdown` completes, then drains
/// in-flight requests, stops the repository runtime and releases the
/// authority (and with it the accounts writer lock).
pub async fn serve<F>(
    state: Arc<StandaloneState>,
    listener: TcpListener,
    shutdown: F,
) -> std::io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    state.start_fts_recovery_worker();
    state.start_indexing_worker_if_configured();
    let app = router(&state);
    let serving = state.serving.clone();
    let graceful = async move {
        shutdown.await;
        // Readiness reports 503 during the drain, before the listener closes.
        serving.store(false, Ordering::SeqCst);
    };
    let outcome = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(graceful)
    .await;
    if !state.shutdown().await {
        eprintln!("standalone runtime: repository cleanup continues after the shared target");
    }
    outcome
}
