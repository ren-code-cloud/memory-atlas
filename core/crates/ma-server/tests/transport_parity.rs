//! Differential contract verification for the external-proposal transport
//! against the shared battery in contracts/fixtures/external-proposal-transport.battery.json
//! (the TypeScript side of the same battery lives in
//! server/scripts/verify-external-transport-parity.ts).
//!
//! Each row drives the REAL axum router with the in-memory ledger; assertions
//! use this battery's "rust" column only. Rows flagged knownDivergence carry
//! recorded dispositions for both implementations; the battery must not be
//! relaxed to make them pass. Entirely process-local (in-memory ledger, no
//! sockets, no database).

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{
    header::HeaderMap, header::AUTHORIZATION, header::CONTENT_TYPE, Method, Request, StatusCode,
};
use ma_application::service::ExternalProposalService;
use ma_persistence::InMemoryLedger;
use ma_server::transport::{external_proposals_router, TransportState};
use serde_json::Value;
use tower::ServiceExt;

const SECURITY_HEADERS: &[(&str, &str)] = &[
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("referrer-policy", "no-referrer"),
    ("cache-control", "no-store"),
];

fn battery_path() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../contracts/fixtures/external-proposal-transport.battery.json")
}

fn router_with(token: Option<&str>) -> axum::Router {
    let ledger = InMemoryLedger::new();
    let service = ExternalProposalService::new(ledger, Box::new(chrono::Utc::now));
    external_proposals_router(Arc::new(TransportState::new(
        service,
        token.map(str::to_owned),
    )))
}

async fn request(
    router: axum::Router,
    method: Method,
    uri: &str,
    authorization: Option<&str>,
    content_type: Option<&str>,
    payload: Option<Vec<u8>>,
) -> (StatusCode, String, HeaderMap) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = authorization {
        builder = builder.header(AUTHORIZATION, token);
    }
    if let Some(media) = content_type {
        builder = builder.header(CONTENT_TYPE, media);
    }
    let request = builder
        .body(Body::from(payload.unwrap_or_default()))
        .expect("valid request");
    let response = router.oneshot(request).await.expect("router responds");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body bytes");
    (
        status,
        String::from_utf8_lossy(&bytes).into_owned(),
        headers,
    )
}

/// Resolves a row's request body the same way the TypeScript runner does:
/// literal, REPEAT:<char>,<count> expansion, or reuse of a previously
/// recorded body with an optional two-level patch.
fn resolve_body(row: &Value, bodies: &mut HashMap<String, String>, row_id: &str) -> Option<String> {
    let mut resolved: Option<String> = row["body"].as_str().map(str::to_owned);
    if let Some(source) = row["reuseBodyOf"].as_str() {
        let base = bodies
            .get(source)
            .cloned()
            .expect("reuseBodyOf source exists");
        resolved = Some(base);
    }
    if let Some(body) = resolved.as_mut() {
        if let Some(spec) = body.strip_prefix("REPEAT:") {
            let (character, count_text) = spec.split_once(',').expect("REPEAT char,count");
            let count: usize = count_text.replace('_', "").parse().expect("REPEAT count");
            let repeated: String = character.repeat(count);
            *body = repeated;
        }
    }
    if let Some(body) = resolved.as_ref() {
        bodies.insert(row_id.to_owned(), body.clone());
    }
    if let Some(patch) = row["patchBody"].as_object() {
        let mut parsed: Value = serde_json::from_str(resolved.as_deref().expect("patch base"))
            .expect("patch base parses");
        for (key, patch_value) in patch {
            let target = match parsed.get_mut(key) {
                Some(existing) => existing,
                None => {
                    let object = parsed.as_object_mut().expect("patch target is an object");
                    object.insert(key.clone(), patch_value.clone());
                    continue;
                }
            };
            if let (Some(target_object), Some(extra)) =
                (target.as_object_mut(), patch_value.as_object())
            {
                for (inner_key, inner_value) in extra {
                    target_object.insert(inner_key.clone(), inner_value.clone());
                }
            } else {
                *target = patch_value.clone();
            }
        }
        resolved = Some(parsed.to_string());
    }
    resolved
}

fn first_same_as_capture_value(
    parsed_body: &Option<Value>,
    alias: &str,
    captures: &HashMap<String, (String, String)>,
) -> bool {
    let Some(array) = parsed_body.as_ref().and_then(Value::as_array) else {
        return false;
    };
    let Some(object) = array.first().and_then(Value::as_object) else {
        return false;
    };
    let Some((record_id, record_candidate)) = captures.get(alias) else {
        return false;
    };
    object.get("id").and_then(Value::as_str) == Some(record_id.as_str())
        && object.get("candidateId").and_then(Value::as_str) == Some(record_candidate.as_str())
}

#[tokio::test]
async fn differential_battery_from_contracts() {
    let raw = std::fs::read_to_string(battery_path()).expect("battery fixture readable");
    let battery: Value = serde_json::from_str(&raw).expect("battery parses");
    let rows: Vec<Value> = battery["rows"].as_array().expect("rows array").to_vec();

    let mut routers: HashMap<String, axum::Router> = HashMap::new();
    let mut bodies: HashMap<String, String> = HashMap::new();
    let mut captures: HashMap<String, (String, String)> = HashMap::new(); // alias -> (id, candidateId)

    for row in &rows {
        let id = row["id"].as_str().expect("row id").to_owned();
        let surface = row["surface"].as_str().expect("surface").to_owned();
        let router = {
            let router = routers
                .entry(surface.clone())
                .or_insert_with(|| match surface.as_str() {
                    "anon" => router_with(None),
                    "token" => router_with(Some("atlas-shared-token")),
                    other => panic!("unknown surface {other}"),
                });
            router.clone()
        };

        let resolved_body = resolve_body(row, &mut bodies, &id);
        let expected = &row["rust"];
        let column = |key: &str| expected.get(key);

        let content_type: Option<&str> = row["contentType"]
            .as_null()
            .map(|()| None)
            .unwrap_or_else(|| row["contentType"].as_str());

        let (status, raw_body, headers) = request(
            router,
            match row["method"].as_str().expect("method") {
                "GET" => Method::GET,
                "POST" => Method::POST,
                other => panic!("unsupported method {other}"),
            },
            row["path"].as_str().expect("path"),
            row["authorization"].as_str(),
            content_type,
            resolved_body.clone().map(String::into_bytes),
        )
        .await;

        let mut problems: Vec<String> = Vec::new();
        if let Some(expected_status) = column("status").and_then(Value::as_u64) {
            if u16::try_from(expected_status).expect("status fits") != status.as_u16() {
                problems.push(format!("status {} != {}", status.as_u16(), expected_status));
            }
        }
        let parsed_body: Option<Value> = if raw_body.is_empty() {
            None
        } else {
            serde_json::from_str(&raw_body).ok()
        };
        if column("emptyBody")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && !raw_body.is_empty()
        {
            problems.push(format!(
                "expected empty body, got {}",
                raw_body.chars().take(60).collect::<String>()
            ));
        }
        if let Some(object) = parsed_body.as_ref().and_then(Value::as_object) {
            if let Some(expected_error) = column("error").and_then(Value::as_str) {
                let actual = object.get("error").and_then(Value::as_str).unwrap_or("");
                if actual != expected_error {
                    problems.push(format!("error {actual} != {expected_error}"));
                }
            }
            if let Some(expected_message) = column("message").and_then(Value::as_str) {
                let actual = object.get("message").and_then(Value::as_str).unwrap_or("");
                if actual != expected_message {
                    problems.push(format!("message {actual} != {expected_message}"));
                }
            }
            if let Some(expected_keys) = column("keysSorted").and_then(Value::as_array) {
                let mut sorted_keys: Vec<String> = object
                    .keys()
                    .map(std::string::ToString::to_string)
                    .collect();
                sorted_keys.sort();
                let expected_keys: Vec<String> = expected_keys
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                if sorted_keys != expected_keys {
                    problems.push(format!("keys {sorted_keys:?} != {expected_keys:?}"));
                }
            }
            if let Some(expected_fields) = column("fields").and_then(Value::as_object) {
                for (field, expected_value) in expected_fields {
                    if object.get(field) != Some(expected_value) {
                        problems.push(format!(
                            "field {field} {} != {}",
                            object.get(field).cloned().unwrap_or(Value::Null),
                            expected_value
                        ));
                    }
                }
            }
            if let Some(spec) = column("sameAsCapture").and_then(Value::as_object) {
                for (field, capture_alias) in spec {
                    let alias = capture_alias.as_str().expect("capture alias");
                    let captured = captures
                        .get(alias)
                        .map(|(record_id, _)| record_id.clone())
                        .expect("capture recorded");
                    let actual = object.get(field).and_then(Value::as_str).unwrap_or("");
                    if actual != captured {
                        problems.push(format!("field {field} does not match capture {alias}"));
                    }
                }
            }
        }
        if let Some(alias) = column("firstSameAsCapture").and_then(Value::as_str) {
            if !first_same_as_capture_value(&parsed_body, alias, &captures) {
                problems.push(format!("first item does not match capture {alias}"));
            }
        }
        if row["securityHeaders"].as_bool().unwrap_or(false)
            || expected
                .get("securityHeaders")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            for (header, expected_value) in SECURITY_HEADERS {
                let actual = headers
                    .get(*header)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or("");
                if actual != *expected_value {
                    problems.push(format!(
                        "security header {header} = {actual} != {expected_value}"
                    ));
                }
            }
        }

        assert!(
            problems.is_empty(),
            "battery row {id} FAILED: {}",
            problems.join("; ")
        );
        println!("PASS {id} status={}", status.as_u16());

        if row["capture"].is_string() && status == StatusCode::CREATED {
            if let Some(object) = parsed_body.as_ref().and_then(Value::as_object) {
                let record_id = object
                    .get("id")
                    .and_then(Value::as_str)
                    .expect("record id")
                    .to_owned();
                let record_candidate = object
                    .get("candidateId")
                    .and_then(Value::as_str)
                    .expect("candidate id")
                    .to_owned();
                captures.insert(
                    row["capture"].as_str().expect("capture alias").to_owned(),
                    (record_id, record_candidate),
                );
            }
        }
    }
    println!(
        "PARITY-RUNNER-SUMMARY rust total={} passed={}",
        rows.len(),
        rows.len()
    );
}
