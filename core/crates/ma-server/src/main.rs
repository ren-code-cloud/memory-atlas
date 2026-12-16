//! Memory Atlas core server: the canonical Rust HTTP API.
//!
//! The binary validates configuration, connects to the configured
//! PostgreSQL database with a bounded pool, binds a loopback-only listener
//! (default 127.0.0.1:9003), and serves the canonical route families:
//!   - health/readiness (public),
//!   - external-proposal intake (3 contract routes, battery-verified),
//!   - human decisions with atomic approval settlement
//!     (external + archive paths; one transaction per approval),
//!   - canonical memory/project/session reads and writes,
//!   - relationships, reuse feedback, lifecycle, knowledge-graph traversal,
//!   - hybrid search and bounded context compilation,
//!   - explicit 501 envelopes for AI-transient analysis paths (not silent).
//!
//! Usage:
//!   ma-server                  bind canonical loopback (default 127.0.0.1:9003)
//!   ma-server --check          validate configuration only; do not bind or connect
//!   ma-server --address <h:p>  bind the given *loopback* address instead
//!   MEMORY_ATLAS_SERVER_BIND=<h:p> has the same effect as --address;
//!   an explicit --address argument wins over the environment variable.
//!
//! Required environment: DATABASE_URL (validated: postgres/postgresql URL)
//! and EMBEDDING_PROVIDER ("openai-compatible" for production, or "mock" for
//! explicitly selected offline runs).
//! Optional: API_TOKEN (shared bearer token for /api routes; health/ready
//! stay public), MEMORY_ATLAS_POOL_MAX_CONNECTIONS (default 5),
//! MEMORY_ATLAS_POOL_ACQUIRE_TIMEOUT_MS (default 5000),
//! AI_BASE_URL (default http://127.0.0.1:4320), AI_TIMEOUT_MS (default
//! 30000), AI_INTERNAL_TOKEN (Python worker bearer token).
//! For "openai-compatible": OPENAI_BASE_URL, optional OPENAI_API_KEY,
//! OPENAI_EMBEDDING_MODEL, EMBEDDING_DIM (fixed at 768), LLM_TIMEOUT_MS.
//! Optional: PROPOSAL_TTL_MS (pending-proposal review window, shared policy
//! with the Node incumbent; default 7 days in milliseconds).
//!
//! Loopback-only behavior is enforced in `ma_server::ServerConfig::parse`,
//! which rejects non-loopback hosts before a socket is opened. Startup
//! verifies database connectivity eagerly and fails cleanly (never printing
//! connection details) when the database is unreachable.

use ma_server::runtime::{serve_runtime, RuntimeConfig, RuntimeError};

fn main() {
    if let Err(error) = run() {
        eprintln!("ma-server: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), RuntimeError> {
    let mut effective: Option<String> = std::env::var("MEMORY_ATLAS_SERVER_BIND")
        .ok()
        .filter(|raw| !raw.trim().is_empty());
    let mut args = std::env::args().skip(1);
    let mut check_only = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--check" => check_only = true,
            "--address" => {
                let Some(value) = args.next() else {
                    return Err(RuntimeError::Config(
                        ma_server::ConfigError::InvalidAddress(
                            "--address requires a host:port value".to_owned(),
                        ),
                    ));
                };
                effective = Some(value);
            }
            "--help" | "-h" => {
                print_help();
                return Ok(());
            }
            other => {
                return Err(RuntimeError::Config(
                    ma_server::ConfigError::InvalidAddress(format!(
                        "unknown argument {other:?}; use --check, --address <host:port>, or --help"
                    )),
                ))
            }
        }
    }
    let bind_override = effective.as_deref();
    let config = RuntimeConfig::from_env_with(None, bind_override)?;
    if check_only {
        // Never print the database URL or token: only their presence.
        println!(
            "ma-server: configuration valid (loopback {}, ephemeral port: {}, database_url configured: {}, bearer token: {}, embedding provider: {})",
            config.bind_address.ip(),
            config.bind_address.port() == 0,
            !config.database_url.is_empty(),
            config.api_token.is_some(),
            config.embedding_provider_label(),
        );
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| RuntimeError::BindFailed(format!("{error}")))?;
    runtime.block_on(serve_runtime(config))
}

fn print_help() {
    println!(
        "ma-server — Memory Atlas core server\n\
         \x20 usage: [--check] [--address <host:port>]\n\
         \x20 binds loopback only; requires DATABASE_URL and EMBEDDING_PROVIDER;\n\
         \x20 serves proposal intake and read-only memory retrieval; no\n\
         \x20 canonical-write or approval path."
    );
}
