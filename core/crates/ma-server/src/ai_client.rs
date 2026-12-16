//! Rust-to-Python AI worker client (config + authenticated transport).
//!
//! Known worker contract (ai/src/memory_atlas_ai):
//!   AI_BASE_URL default http://127.0.0.1:4320, AI_TIMEOUT_MS default 30000,
//!   AI_INTERNAL_TOKEN required by the worker. The worker exposes
//!   GET /healthz, GET /readyz and POST /v1/session-understanding/proposals.
//!
//! Python never approves or persists canonical memories; it returns advisory
//! analysis which the Rust core validates before storing anything.

use std::time::Duration;

/// Validated connection settings for the Python AI worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiWorkerConfig {
    pub base_url: String,
    pub timeout: Duration,
    /// Present when AI_INTERNAL_TOKEN is set; sent as `Bearer` on worker calls.
    pub has_token: bool,
    token: Option<String>,
}

impl AiWorkerConfig {
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Test/assembly constructor; production code parses from the environment.
    pub fn new(base_url: String, timeout: Duration, token: Option<String>) -> Self {
        Self {
            base_url,
            timeout,
            has_token: token.is_some(),
            token,
        }
    }
}

/// Parses AI worker settings from the environment. Never logs the token.
pub fn ai_worker_config_from_env() -> Result<AiWorkerConfig, String> {
    let base_url = std::env::var("AI_BASE_URL")
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:4320".to_owned());
    if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
        return Err("AI_BASE_URL must be an HTTP(S) URL".to_owned());
    }
    let timeout_ms = std::env::var("AI_TIMEOUT_MS")
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
        .map(|raw| {
            raw.parse::<u64>()
                .ok()
                .filter(|value| (1..=3_600_000).contains(value))
                .ok_or_else(|| "AI_TIMEOUT_MS must be an integer between 1 and 3600000".to_owned())
        })
        .transpose()?
        .unwrap_or(30_000);
    let token = std::env::var("AI_INTERNAL_TOKEN")
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty());
    Ok(AiWorkerConfig {
        base_url,
        timeout: Duration::from_millis(timeout_ms),
        has_token: token.is_some(),
        token,
    })
}

/// Proves the Rust-to-Python path: GET {base}/healthz with the internal
/// bearer token when configured. Returns the HTTP status code.
pub async fn check_worker_health(config: &AiWorkerConfig) -> Result<u16, String> {
    let client = reqwest::Client::builder()
        .timeout(config.timeout)
        .build()
        .map_err(|error| format!("ai client build failed: {error}"))?;
    let url = format!("{}/healthz", config.base_url.trim_end_matches('/'));
    let mut request = client.get(&url);
    if let Some(token) = config.token() {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("ai worker unreachable: {error}"))?;
    Ok(response.status().as_u16())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static AI_ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn parses_ai_worker_defaults() {
        let _guard = AI_ENV_LOCK.lock().expect("ai env lock");
        std::env::remove_var("AI_TIMEOUT_MS");
        std::env::remove_var("AI_INTERNAL_TOKEN");
        let config = ai_worker_config_from_env().expect("defaults parse");
        assert_eq!(config.base_url, "http://127.0.0.1:4320");
        assert_eq!(config.timeout, Duration::from_millis(30_000));
        assert!(!config.has_token);
    }

    #[test]
    fn rejects_bad_ai_worker_settings() {
        let _guard = AI_ENV_LOCK.lock().expect("ai env lock");
        std::env::set_var("AI_BASE_URL", "ftp://example.com");
        assert!(ai_worker_config_from_env().is_err());
        std::env::set_var("AI_BASE_URL", "http://127.0.0.1:4320");
        std::env::set_var("AI_TIMEOUT_MS", "abc");
        assert!(ai_worker_config_from_env().is_err());
        std::env::remove_var("AI_TIMEOUT_MS");
        std::env::remove_var("AI_BASE_URL");
    }
}
