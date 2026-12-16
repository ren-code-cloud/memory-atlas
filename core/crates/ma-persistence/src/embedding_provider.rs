use std::fmt;
use std::time::Duration;

use reqwest::header::CONTENT_TYPE;
use reqwest::StatusCode;
use serde_json::{json, Value};

use ma_application::port::{
    EmbeddingFailureKind, EmbeddingPort, EmbeddingProviderError, ProviderIdentity,
};
use ma_application::retrieval::EMBEDDING_DIMENSION;

const PROVIDER: &str = "openai-compatible";

#[derive(Clone, PartialEq, Eq)]
pub struct SecretApiKey(String);

impl SecretApiKey {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct OpenAiCompatibleEmbeddingConfig {
    pub base_url: String,
    pub api_key: Option<SecretApiKey>,
    pub model: String,
    pub dimensions: usize,
    pub timeout: Duration,
}

impl fmt::Debug for OpenAiCompatibleEmbeddingConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatibleEmbeddingConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("model", &self.model)
            .field("dimensions", &self.dimensions)
            .field("timeout", &self.timeout)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbeddingProviderConfig {
    Mock,
    OpenAiCompatible(OpenAiCompatibleEmbeddingConfig),
}

pub fn build_embedding_body(inputs: &[String], model: &str) -> Value {
    json!({ "model": model, "input": inputs })
}

pub fn parse_embedding_response(
    payload: &Value,
    expected_count: usize,
) -> Result<Vec<Vec<f64>>, EmbeddingProviderError> {
    if !payload.is_object() {
        return Err(malformed("provider returned a non-object envelope"));
    }
    let Some(data) = payload.get("data").and_then(Value::as_array) else {
        return Err(malformed("provider envelope has no data array"));
    };
    if data.len() != expected_count {
        return Err(malformed(format!(
            "provider returned {} vectors for {} inputs",
            data.len(),
            expected_count
        )));
    }
    let indexed = data
        .iter()
        .all(|entry| entry.get("index").is_some_and(Value::is_number));
    let mut entries: Vec<&Value> = data.iter().collect();
    if indexed {
        entries.sort_by(|left, right| {
            let left = left.get("index").and_then(Value::as_f64).unwrap_or(0.0);
            let right = right.get("index").and_then(Value::as_f64).unwrap_or(0.0);
            left.partial_cmp(&right)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    let mut vectors = Vec::with_capacity(entries.len());
    for (index, entry) in entries.into_iter().enumerate() {
        let Some(embedding) = entry.get("embedding").and_then(Value::as_array) else {
            return Err(malformed(format!("vector {index} is not an array")));
        };
        let mut components = Vec::with_capacity(embedding.len());
        for component in embedding {
            let Some(component) = component.as_f64().filter(|value| value.is_finite()) else {
                return Err(malformed(format!(
                    "vector {index} contains a non-numeric component"
                )));
            };
            components.push(component);
        }
        vectors.push(components);
    }
    Ok(vectors)
}

fn malformed(message: impl Into<String>) -> EmbeddingProviderError {
    EmbeddingProviderError {
        kind: EmbeddingFailureKind::Malformed,
        message: message.into(),
        provider: None,
    }
}

fn provider_error(
    kind: EmbeddingFailureKind,
    message: impl Into<String>,
) -> EmbeddingProviderError {
    EmbeddingProviderError {
        kind,
        message: message.into(),
        provider: Some(PROVIDER.to_owned()),
    }
}

pub struct OpenAiCompatibleEmbeddingProvider {
    config: OpenAiCompatibleEmbeddingConfig,
    client: reqwest::Client,
    identity: ProviderIdentity,
}

impl OpenAiCompatibleEmbeddingProvider {
    pub fn new(config: OpenAiCompatibleEmbeddingConfig) -> Result<Self, EmbeddingProviderError> {
        if config.dimensions != EMBEDDING_DIMENSION {
            return Err(provider_error(
                EmbeddingFailureKind::DimensionMismatch,
                format!(
                    "embedding dimensions must be {EMBEDDING_DIMENSION}; configured {}",
                    config.dimensions
                ),
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|_| {
                provider_error(
                    EmbeddingFailureKind::Unavailable,
                    "failed to construct embedding HTTP client",
                )
            })?;
        let identity = ProviderIdentity {
            provider: PROVIDER.to_owned(),
            model: config.model.clone(),
        };
        Ok(Self {
            config,
            client,
            identity,
        })
    }

    fn endpoint(&self) -> String {
        format!("{}/embeddings", self.config.base_url.trim_end_matches('/'))
    }
}

impl EmbeddingPort for OpenAiCompatibleEmbeddingProvider {
    fn identity(&self) -> ProviderIdentity {
        self.identity.clone()
    }

    async fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f64>>, EmbeddingProviderError> {
        let mut request = self
            .client
            .post(self.endpoint())
            .header(CONTENT_TYPE, "application/json")
            .json(&build_embedding_body(inputs, &self.config.model));
        if let Some(api_key) = &self.config.api_key {
            request = request.bearer_auth(api_key.expose());
        }
        let response = request.send().await.map_err(|error| {
            if error.is_timeout() {
                provider_error(
                    EmbeddingFailureKind::Timeout,
                    "embedding provider request timed out",
                )
            } else {
                provider_error(
                    EmbeddingFailureKind::Unavailable,
                    "embedding provider request failed",
                )
            }
        })?;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            return Err(provider_error(
                EmbeddingFailureKind::RateLimit,
                "embedding provider rate limit hit",
            ));
        }
        if !response.status().is_success() {
            return Err(provider_error(
                EmbeddingFailureKind::Unavailable,
                format!("embedding provider HTTP {}", response.status()),
            ));
        }
        let payload: Value = response.json().await.map_err(|_| {
            provider_error(
                EmbeddingFailureKind::Malformed,
                "embedding provider returned non-JSON HTTP body",
            )
        })?;
        let vectors = parse_embedding_response(&payload, inputs.len())?;
        for vector in &vectors {
            if vector.len() != self.config.dimensions {
                return Err(provider_error(
                    EmbeddingFailureKind::DimensionMismatch,
                    format!(
                        "model \"{}\" returned {} dimensions; deployment is fixed at {}",
                        self.config.model,
                        vector.len(),
                        self.config.dimensions
                    ),
                ));
            }
        }
        Ok(vectors)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode, Uri};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::Router;
    use serde_json::{json, Value};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    use super::{
        build_embedding_body, parse_embedding_response, OpenAiCompatibleEmbeddingConfig,
        OpenAiCompatibleEmbeddingProvider, SecretApiKey, CONTENT_TYPE,
    };
    use ma_application::port::{EmbeddingFailureKind, EmbeddingPort};
    use ma_application::retrieval::EMBEDDING_DIMENSION;

    struct FakeBehavior {
        status: StatusCode,
        body: String,
        content_type: &'static str,
        delay: Option<Duration>,
    }

    impl FakeBehavior {
        fn json(body: Value) -> Self {
            Self {
                status: StatusCode::OK,
                body: body.to_string(),
                content_type: "application/json",
                delay: None,
            }
        }

        fn status(status: StatusCode) -> Self {
            Self {
                status,
                body: json!({ "error": "provider failure" }).to_string(),
                content_type: "application/json",
                delay: None,
            }
        }
    }

    struct Captured {
        uri: String,
        headers: HeaderMap,
        body: Vec<u8>,
    }

    #[derive(Clone)]
    struct FakeState {
        status: StatusCode,
        body: String,
        content_type: &'static str,
        delay: Option<Duration>,
        captured: Arc<Mutex<Option<Captured>>>,
    }

    struct FakeServer {
        base_url: String,
        captured: Arc<Mutex<Option<Captured>>>,
        handle: JoinHandle<()>,
    }

    impl Drop for FakeServer {
        fn drop(&mut self) {
            self.handle.abort();
        }
    }

    async fn fake_handler(
        State(state): State<FakeState>,
        uri: Uri,
        headers: HeaderMap,
        body: Bytes,
    ) -> Response {
        *state.captured.lock().expect("capture lock") = Some(Captured {
            uri: uri.to_string(),
            headers,
            body: body.to_vec(),
        });
        if let Some(delay) = state.delay {
            tokio::time::sleep(delay).await;
        }
        (
            state.status,
            [(CONTENT_TYPE, state.content_type)],
            state.body,
        )
            .into_response()
    }

    async fn start_fake(behavior: FakeBehavior) -> FakeServer {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("fake listener binds");
        let address = listener.local_addr().expect("fake listener address");
        let captured = Arc::new(Mutex::new(None));
        let state = FakeState {
            status: behavior.status,
            body: behavior.body,
            content_type: behavior.content_type,
            delay: behavior.delay,
            captured: Arc::clone(&captured),
        };
        let app = Router::new()
            .route("/v1/embeddings", post(fake_handler))
            .with_state(state);
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        FakeServer {
            base_url: format!("http://{address}/v1"),
            captured,
            handle,
        }
    }

    fn vector(first: f64) -> Vec<f64> {
        let mut vector = vec![0.1; EMBEDDING_DIMENSION];
        vector[0] = first;
        vector
    }

    fn envelope(vectors: Vec<Value>) -> Value {
        json!({ "data": vectors })
    }

    fn indexed(index: usize, first: f64) -> Value {
        json!({ "index": index, "embedding": vector(first) })
    }

    fn provider(base_url: &str) -> OpenAiCompatibleEmbeddingProvider {
        OpenAiCompatibleEmbeddingProvider::new(OpenAiCompatibleEmbeddingConfig {
            base_url: base_url.to_owned(),
            api_key: None,
            model: "test-embed-model".to_owned(),
            dimensions: EMBEDDING_DIMENSION,
            timeout: Duration::from_secs(2),
        })
        .expect("provider builds")
    }

    fn provider_with_key(base_url: &str, key: &str) -> OpenAiCompatibleEmbeddingProvider {
        OpenAiCompatibleEmbeddingProvider::new(OpenAiCompatibleEmbeddingConfig {
            base_url: base_url.to_owned(),
            api_key: Some(SecretApiKey::new(key)),
            model: "test-embed-model".to_owned(),
            dimensions: EMBEDDING_DIMENSION,
            timeout: Duration::from_secs(2),
        })
        .expect("provider builds")
    }

    #[test]
    fn request_body_carries_model_and_inputs() {
        let inputs = vec!["first".to_owned(), "second".to_owned()];
        let body = build_embedding_body(&inputs, "model-x");
        assert_eq!(body["model"], "model-x");
        assert_eq!(body["input"], json!(["first", "second"]));
    }

    #[test]
    fn parse_reorders_indexed_vectors() {
        let payload = envelope(vec![indexed(1, 2.0), indexed(0, 1.0)]);
        let vectors = parse_embedding_response(&payload, 2).expect("valid envelope");
        assert_eq!(vectors[0][0], 1.0);
        assert_eq!(vectors[1][0], 2.0);
    }

    #[test]
    fn parse_preserves_order_without_full_index_echo() {
        let payload = envelope(vec![
            json!({ "index": 0, "embedding": vector(1.0) }),
            json!({ "embedding": vector(2.0) }),
        ]);
        let vectors = parse_embedding_response(&payload, 2).expect("valid envelope");
        assert_eq!(vectors[0][0], 1.0);
        assert_eq!(vectors[1][0], 2.0);
    }

    #[test]
    fn parse_rejects_malformed_envelopes() {
        for (label, payload, expected_count) in [
            ("non-object", json!("nope"), 1),
            ("missing data", json!({}), 1),
            ("count mismatch", envelope(vec![indexed(0, 1.0)]), 2),
            (
                "non-array vector",
                envelope(vec![json!({ "embedding": "nope" })]),
                1,
            ),
            (
                "non-numeric component",
                envelope(vec![json!({ "embedding": ["nope"] })]),
                1,
            ),
        ] {
            let error = parse_embedding_response(&payload, expected_count)
                .expect_err("malformed envelope must fail");
            assert_eq!(
                error.kind,
                EmbeddingFailureKind::Malformed,
                "{label} must be malformed"
            );
        }
    }

    #[test]
    fn config_debug_redacts_api_key() {
        let config = OpenAiCompatibleEmbeddingConfig {
            base_url: "https://api.example.com/v1".to_owned(),
            api_key: Some(SecretApiKey::new("sk-super-secret")),
            model: "model-x".to_owned(),
            dimensions: EMBEDDING_DIMENSION,
            timeout: Duration::from_secs(60),
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("sk-super-secret"));
        assert!(debug.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn sends_openai_compatible_request_without_auth_when_key_is_absent() {
        let server = start_fake(FakeBehavior::json(envelope(vec![indexed(0, 1.0)]))).await;
        let vectors = provider(&server.base_url)
            .embed(&["hello world".to_owned()])
            .await
            .expect("provider succeeds");
        assert_eq!(vectors.len(), 1);
        assert_eq!(vectors[0].len(), EMBEDDING_DIMENSION);
        let captured = server.captured.lock().expect("capture lock");
        let captured = captured.as_ref().expect("request captured");
        assert_eq!(captured.uri, "/v1/embeddings");
        assert!(captured.headers.get(CONTENT_TYPE).is_some());
        assert!(captured
            .headers
            .get(reqwest::header::AUTHORIZATION)
            .is_none());
        let body: Value = serde_json::from_slice(&captured.body).expect("request JSON");
        assert_eq!(body["model"], "test-embed-model");
        assert_eq!(body["input"], json!(["hello world"]));
    }

    #[tokio::test]
    async fn sends_bearer_auth_when_key_is_configured() {
        let server = start_fake(FakeBehavior::json(envelope(vec![indexed(0, 1.0)]))).await;
        provider_with_key(&server.base_url, "test-key")
            .embed(&["hello".to_owned()])
            .await
            .expect("provider succeeds");
        let captured = server.captured.lock().expect("capture lock");
        let captured = captured.as_ref().expect("request captured");
        assert_eq!(
            captured
                .headers
                .get(reqwest::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer test-key")
        );
    }

    #[tokio::test]
    async fn rejects_wrong_dimensions() {
        let server = start_fake(FakeBehavior::json(envelope(vec![json!({
            "index": 0,
            "embedding": vec![0.1; EMBEDDING_DIMENSION + 8]
        })])))
        .await;
        let error = provider(&server.base_url)
            .embed(&["hello".to_owned()])
            .await
            .expect_err("wrong dimension must fail");
        assert_eq!(error.kind, EmbeddingFailureKind::DimensionMismatch);
        assert_eq!(error.provider.as_deref(), Some("openai-compatible"));
    }

    #[tokio::test]
    async fn maps_rate_limit_and_server_failures() {
        for (status, expected) in [
            (
                StatusCode::TOO_MANY_REQUESTS,
                EmbeddingFailureKind::RateLimit,
            ),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                EmbeddingFailureKind::Unavailable,
            ),
            (StatusCode::UNAUTHORIZED, EmbeddingFailureKind::Unavailable),
        ] {
            let server = start_fake(FakeBehavior::status(status)).await;
            let error = provider(&server.base_url)
                .embed(&["hello".to_owned()])
                .await
                .expect_err("status failure must fail");
            assert_eq!(error.kind, expected);
            assert_eq!(error.provider.as_deref(), Some("openai-compatible"));
        }
    }

    #[tokio::test]
    async fn maps_non_json_and_malformed_payloads() {
        for behavior in [
            FakeBehavior {
                status: StatusCode::OK,
                body: "<html>bad gateway</html>".to_owned(),
                content_type: "text/html",
                delay: None,
            },
            FakeBehavior::json(json!({ "nope": true })),
            FakeBehavior::json(envelope(vec![json!({ "embedding": ["nope"] })])),
        ] {
            let server = start_fake(behavior).await;
            let error = provider(&server.base_url)
                .embed(&["hello".to_owned()])
                .await
                .expect_err("malformed body must fail");
            assert_eq!(error.kind, EmbeddingFailureKind::Malformed);
        }
    }

    #[tokio::test]
    async fn maps_timeout() {
        let server = start_fake(FakeBehavior {
            status: StatusCode::OK,
            body: envelope(vec![indexed(0, 1.0)]).to_string(),
            content_type: "application/json",
            delay: Some(Duration::from_millis(200)),
        })
        .await;
        let provider = OpenAiCompatibleEmbeddingProvider::new(OpenAiCompatibleEmbeddingConfig {
            base_url: server.base_url.clone(),
            api_key: None,
            model: "test-embed-model".to_owned(),
            dimensions: EMBEDDING_DIMENSION,
            timeout: Duration::from_millis(50),
        })
        .expect("provider builds");
        let error = provider
            .embed(&["hello".to_owned()])
            .await
            .expect_err("timeout must fail");
        assert_eq!(error.kind, EmbeddingFailureKind::Timeout);
        assert_eq!(error.provider.as_deref(), Some("openai-compatible"));
    }

    #[tokio::test]
    async fn maps_transport_failure_to_unavailable() {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("temporary listener");
        let address = listener.local_addr().expect("temporary address");
        let handle = tokio::spawn(async move {
            if let Ok((socket, _)) = listener.accept().await {
                drop(socket);
            }
        });
        let error = provider(&format!("http://{address}/v1"))
            .embed(&["hello".to_owned()])
            .await
            .expect_err("transport failure must fail");
        let _ = handle.await;
        assert_eq!(error.kind, EmbeddingFailureKind::Unavailable);
        assert_eq!(error.provider.as_deref(), Some("openai-compatible"));
    }
}
