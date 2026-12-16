//! Shared API state for the canonical route families: the bounded
//! PostgreSQL pool plus the optional shared bearer token.

use sqlx::PgPool;

#[derive(Clone)]
pub struct ApiState {
    pub pool: PgPool,
    pub api_token: Option<String>,
    /// Pending-proposal TTL in milliseconds (PROPOSAL_TTL_MS, shared policy
    /// with the Node incumbent). Read by settlement handlers to expire stale
    /// proposals instead of approving them.
    pub proposal_ttl_ms: i64,
}

impl ApiState {
    pub fn new(pool: PgPool, api_token: Option<String>, proposal_ttl_ms: i64) -> Self {
        Self {
            pool,
            api_token,
            proposal_ttl_ms,
        }
    }
}
