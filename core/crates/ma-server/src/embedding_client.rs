//! Bounded client for the local Python embedding worker (EMB-02).
//!
//! The worker exposes `POST /v1/embeddings` with an internal bearer token and
//! returns `{ model, dimensions, vectors, durationMs }`. This client validates
//! every bound and the declared dimensions before a vector can reach storage.
//! It never logs memory text and never retries a request on its own.

use std::time::Duration;

use ma_storage::MAX_DIMENSIONS;
use serde::{Deserialize, Serialize};

use crate::ai_client::AiWorkerConfig;

/// Maximum inputs in one embedding request, matching the worker contract.
pub const MAX_BATCH: usize = 32;
/// Maximum characters in one embedding input, matching the worker contract.
pub const MAX_INPUT_CHARS: usize = 8000;

#[derive(Serialize)]
struct EmbeddingRequest<'a> {
    inputs: &'a [String],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmbeddingWire {
    model: String,
    dimensions: usize,
    vectors: Vec<Vec<f64>>,
    duration_ms: u64,
}

/// One validated embedding result.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddingResponse {
    pub model: String,
    pub dimensions: usize,
    pub vectors: Vec<Vec<f32>>,
    pub duration_ms: u64,
}

/// Sanitized failure. It never carries worker text, input text or a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddingClientError {
    InvalidInput,
    InvalidConfiguration,
    Timeout,
    Unavailable,
    MalformedResponse,
    DimensionsMismatch,
}

impl std::fmt::Display for EmbeddingClientError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidInput => "the embedding input is invalid",
            Self::InvalidConfiguration => "the embedding configuration is invalid",
            Self::Timeout => "the embedding worker timed out",
            Self::Unavailable => "the embedding worker is unavailable",
            Self::MalformedResponse => "the embedding worker returned an invalid response",
            Self::DimensionsMismatch => "the embedding dimensions do not match the index",
        })
    }
}

impl std::error::Error for EmbeddingClientError {}

/// One client bound to one worker and one expected dimension count.
#[derive(Clone)]
pub struct LocalEmbeddingClient {
    base_url: String,
    token: Option<String>,
    timeout: Duration,
    expected_dimensions: usize,
    http: reqwest::Client,
}

impl LocalEmbeddingClient {
    pub fn new(
        config: &AiWorkerConfig,
        expected_dimensions: usize,
    ) -> Result<Self, EmbeddingClientError> {
        if expected_dimensions == 0 || expected_dimensions as u32 > MAX_DIMENSIONS {
            return Err(EmbeddingClientError::InvalidConfiguration);
        }
        let http = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|_| EmbeddingClientError::InvalidConfiguration)?;
        Ok(Self {
            base_url: config.base_url.trim_end_matches('/').to_owned(),
            token: config.token().map(str::to_owned),
            timeout: config.timeout,
            expected_dimensions,
            http,
        })
    }

    pub fn expected_dimensions(&self) -> usize {
        self.expected_dimensions
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    fn authorized(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    /// Worker liveness. True only for a 2xx health response.
    pub async fn health(&self) -> Result<bool, EmbeddingClientError> {
        let request = self
            .http
            .get(format!("{}/healthz", self.base_url))
            .timeout(self.timeout);
        let response = self
            .authorized(request)
            .send()
            .await
            .map_err(map_transport)?;
        Ok(response.status().is_success())
    }

    /// Embeds one bounded batch. A vector is returned only after the whole
    /// response validates against the expected count and dimensions.
    pub async fn embed(
        &self,
        inputs: &[String],
    ) -> Result<EmbeddingResponse, EmbeddingClientError> {
        validate_inputs(inputs)?;
        let request = self
            .http
            .post(format!("{}/v1/embeddings", self.base_url))
            .timeout(self.timeout)
            .json(&EmbeddingRequest { inputs });
        let response = self
            .authorized(request)
            .send()
            .await
            .map_err(map_transport)?;
        if response.status().as_u16() == 429 || response.status().is_server_error() {
            return Err(EmbeddingClientError::Unavailable);
        }
        if !response.status().is_success() {
            return Err(EmbeddingClientError::MalformedResponse);
        }
        let wire: EmbeddingWire = response
            .json()
            .await
            .map_err(|_| EmbeddingClientError::MalformedResponse)?;
        to_response(wire, inputs.len(), self.expected_dimensions)
    }
}

fn map_transport(error: reqwest::Error) -> EmbeddingClientError {
    if error.is_timeout() {
        EmbeddingClientError::Timeout
    } else {
        EmbeddingClientError::Unavailable
    }
}

fn validate_inputs(inputs: &[String]) -> Result<(), EmbeddingClientError> {
    if inputs.is_empty() || inputs.len() > MAX_BATCH {
        return Err(EmbeddingClientError::InvalidInput);
    }
    for input in inputs {
        if input.is_empty() || input.len() > MAX_INPUT_CHARS || input.contains('\0') {
            return Err(EmbeddingClientError::InvalidInput);
        }
    }
    Ok(())
}

fn to_response(
    wire: EmbeddingWire,
    expected_count: usize,
    expected_dimensions: usize,
) -> Result<EmbeddingResponse, EmbeddingClientError> {
    if wire.model.is_empty() || wire.model.len() > 200 {
        return Err(EmbeddingClientError::MalformedResponse);
    }
    if wire.dimensions != expected_dimensions {
        return Err(EmbeddingClientError::DimensionsMismatch);
    }
    if wire.vectors.len() != expected_count {
        return Err(EmbeddingClientError::MalformedResponse);
    }
    let mut vectors = Vec::with_capacity(wire.vectors.len());
    for vector in wire.vectors {
        if vector.len() != expected_dimensions {
            return Err(EmbeddingClientError::DimensionsMismatch);
        }
        let mut converted = Vec::with_capacity(vector.len());
        for value in vector {
            let value = value as f32;
            if !value.is_finite() {
                return Err(EmbeddingClientError::MalformedResponse);
            }
            converted.push(value);
        }
        vectors.push(converted);
    }
    Ok(EmbeddingResponse {
        model: wire.model,
        dimensions: wire.dimensions,
        vectors,
        duration_ms: wire.duration_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire(dimensions: usize, count: usize) -> EmbeddingWire {
        EmbeddingWire {
            model: "nomic-embed-text".to_owned(),
            dimensions,
            vectors: vec![vec![0.5; dimensions]; count],
            duration_ms: 3,
        }
    }

    #[test]
    fn accepts_a_matching_response() {
        let response = to_response(wire(768, 2), 2, 768).expect("valid");
        assert_eq!(response.dimensions, 768);
        assert_eq!(response.vectors.len(), 2);
        assert_eq!(response.vectors[0].len(), 768);
    }

    #[test]
    fn rejects_wrong_dimensions_count_and_non_finite_values() {
        assert_eq!(
            to_response(wire(384, 1), 1, 768).unwrap_err(),
            EmbeddingClientError::DimensionsMismatch
        );
        assert_eq!(
            to_response(wire(768, 2), 1, 768).unwrap_err(),
            EmbeddingClientError::MalformedResponse
        );
        let mut bad = wire(768, 1);
        bad.vectors[0][0] = f64::NAN;
        assert_eq!(
            to_response(bad, 1, 768).unwrap_err(),
            EmbeddingClientError::MalformedResponse
        );
        let mut bad = wire(768, 1);
        bad.model = String::new();
        assert_eq!(
            to_response(bad, 1, 768).unwrap_err(),
            EmbeddingClientError::MalformedResponse
        );
    }

    #[test]
    fn validates_batch_bounds_and_text() {
        assert_eq!(
            validate_inputs(&[]).unwrap_err(),
            EmbeddingClientError::InvalidInput
        );
        let too_many: Vec<String> = (0..=MAX_BATCH)
            .map(|index| format!("text {index}"))
            .collect();
        assert_eq!(
            validate_inputs(&too_many).unwrap_err(),
            EmbeddingClientError::InvalidInput
        );
        assert_eq!(
            validate_inputs(&[String::new()]).unwrap_err(),
            EmbeddingClientError::InvalidInput
        );
        assert_eq!(
            validate_inputs(&["a\0b".to_owned()]).unwrap_err(),
            EmbeddingClientError::InvalidInput
        );
        assert_eq!(
            validate_inputs(&["x".repeat(MAX_INPUT_CHARS + 1)]).unwrap_err(),
            EmbeddingClientError::InvalidInput
        );
        assert!(validate_inputs(&["ok".to_owned()]).is_ok());
    }

    #[test]
    fn configuration_rejects_impossible_dimensions() {
        let config = AiWorkerConfig::new(
            "http://127.0.0.1:4320".to_owned(),
            Duration::from_millis(100),
            None,
        );
        assert_eq!(
            LocalEmbeddingClient::new(&config, 0).err(),
            Some(EmbeddingClientError::InvalidConfiguration)
        );
        assert!(LocalEmbeddingClient::new(&config, 768).is_ok());
    }

    /// Real inference against a locally running Python embedding worker.
    /// Requires MVP03A_AI_BASE_URL and AI_INTERNAL_TOKEN in the environment.
    #[tokio::test]
    #[ignore = "live local embedding worker"]
    async fn live_worker_embeds_real_vectors() {
        let base = std::env::var("MVP03A_AI_BASE_URL").expect("worker URL");
        let token = std::env::var("AI_INTERNAL_TOKEN").ok();
        let config = AiWorkerConfig::new(base, Duration::from_secs(120), token);
        let client = LocalEmbeddingClient::new(&config, 768).expect("client");
        assert!(client.health().await.expect("health"), "worker is healthy");
        let response = client
            .embed(&[
                "Rust API routing and error handling".to_owned(),
                "Frontend CSS layout and responsive styling".to_owned(),
            ])
            .await
            .expect("real embedding");
        assert_eq!(response.dimensions, 768);
        assert_eq!(response.vectors.len(), 2);
        assert!(response.vectors.iter().all(|vector| vector.len() == 768));
        assert!(response
            .vectors
            .iter()
            .flatten()
            .all(|value| value.is_finite()));
        assert!(response
            .vectors
            .iter()
            .any(|vector| vector.iter().any(|value| *value != 0.0)));
        eprintln!(
            "live_embedding model={} dimensions={} duration_ms={}",
            response.model, response.dimensions, response.duration_ms
        );
    }
}
