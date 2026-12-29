//! Memory Atlas MCP stdio bridge (MA-MCP-READY R1).
//!
//! This binary owns no deployment state. It forwards each stdio line as
//! one `POST` to the MCP endpoint served in-process by `ma-auth serve`
//! (`POST /mcp`) and prints the response body as one stdout line. The
//! server process is the single holder of the accounts writer lock, so
//! MCP clients and the web API run simultaneously; the Python broker
//! this replaces is obsolete, and a second `ma-mcp` process competing
//! for that lock can no longer happen structurally.
//!
//! Environment:
//! - `MEMORY_ATLAS_INTEGRATION_TOKEN` (required): plaintext integration
//!   token issued by `ma-auth integration issue`. Absence is fatal
//!   before the loop starts. The token is only ever sent to the MCP
//!   endpoint as a bearer credential; the bridge never verifies it.
//! - `MEMORY_ATLAS_MCP_URL` (optional): MCP endpoint URL. Default
//!   `http://127.0.0.1:9013/mcp`, matching the standalone server's
//!   default bind port.
//! - `MEMORY_ATLAS_DEPLOYMENT_ROOT` (legacy): accepted and ignored for
//!   configuration compatibility. The bridge opens no deployment, no
//!   accounts store and no repository.
//!
//! Failures and silence: a line without an `id` is a notification and
//! never produces stdout, whatever the endpoint answers (empty `202`,
//! `401` body, or transport failure). A line with an `id` that gets an
//! empty body under any status, or a transport failure (endpoint
//! unreachable, response body unreadable), is answered with one
//! synthesized JSON-RPC error (code `-32003`, sanitized message)
//! carrying the request `id`, and the loop continues. A non-empty body
//! for a request line passes through verbatim, trimmed.

use std::error::Error;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Default MCP endpoint: the standalone server's default loopback bind.
const DEFAULT_MCP_URL: &str = "http://127.0.0.1:9013/mcp";
const UNAVAILABLE_CODE: i64 = -32003;
const UNAVAILABLE_MESSAGE: &str = "memory-atlas backend unavailable";

/// Trims trailing CR/LF and spaces from the env token value (shell and
/// file captures often append them). Interior whitespace is preserved,
/// so a malformed token still fails closed at the server.
fn trimmed_token(value: String) -> Option<String> {
    let trimmed = value.trim_end_matches(['\r', '\n', ' ']);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Bridge configuration resolved from the environment before the loop.
struct BridgeConfig {
    token: String,
    url: String,
}

fn config_from_env() -> Result<BridgeConfig, Box<dyn Error>> {
    // Accepted and ignored for compatibility with pre-R1 client configs:
    // the bridge has no deployment root to point at anymore.
    let _legacy_deployment_root = std::env::var("MEMORY_ATLAS_DEPLOYMENT_ROOT").ok();
    let token = std::env::var("MEMORY_ATLAS_INTEGRATION_TOKEN")
        .ok()
        .and_then(trimmed_token)
        .ok_or("MEMORY_ATLAS_INTEGRATION_TOKEN is required")?;
    let url = std::env::var("MEMORY_ATLAS_MCP_URL")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_MCP_URL.to_owned());
    Ok(BridgeConfig { token, url })
}

/// The request `id` when the line parses carrying one. `None` means
/// the line is a notification (or unparseable), and notifications are
/// always silent on stdout.
fn request_id(line: &str) -> Option<Value> {
    serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|value| value.get("id").cloned())
}

/// The synthesized JSON-RPC error line for a request that got no usable
/// answer, carrying that request's `id`.
fn unavailable_response(id: &Value) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": UNAVAILABLE_CODE, "message": UNAVAILABLE_MESSAGE }
    })
    .to_string()
}

/// The transport-failure answer for one request line, if any.
/// Notifications (no `id`) produce nothing.
fn transport_failure_response(line: &str) -> Option<String> {
    request_id(line).map(|id| unavailable_response(&id))
}

/// Maps one HTTP response onto the stdio line to print, if any.
/// Silence rule: silence iff the request line is a notification (no
/// `id`), whatever the status or body, so a `401` body for a
/// notification is suppressed too. For a request line: a non-empty
/// body passes through verbatim, trimmed (including `401` JSON-RPC
/// error bodies); an empty body under any status synthesizes the
/// `-32003` error under the request `id`. Our server never answers a
/// request with `202`, so an empty `202` for a request lands in the
/// same synthesized-error case rather than silence.
fn map_response(line: &str, body: &str) -> Option<String> {
    let id = request_id(line)?;
    let trimmed = body.trim();
    if trimmed.is_empty() {
        Some(unavailable_response(&id))
    } else {
        Some(trimmed.to_owned())
    }
}

/// Forwards one line to the MCP endpoint. Every failure collapses to
/// `Err(())`: the caller answers with the sanitized unavailable error
/// and continues the loop; transport detail never reaches stdout.
struct HttpTransport {
    client: reqwest::Client,
    url: String,
    token: String,
}

impl HttpTransport {
    async fn post(&self, line: &str) -> Result<String, ()> {
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(&self.token)
            .header("content-type", "application/json")
            .body(line.to_owned())
            .send()
            .await
            .map_err(|_| ())?;
        response.text().await.map_err(|_| ())
    }
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("ma-mcp: {error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    let config = config_from_env()?;
    let transport = HttpTransport {
        client: reqwest::Client::builder().build()?,
        url: config.url,
        token: config.token,
    };

    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin).lines();
    let mut stdout = tokio::io::stdout();
    while let Some(line) = reader.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let response = match transport.post(&line).await {
            Ok(body) => map_response(&line, &body),
            Err(()) => transport_failure_response(&line),
        };
        if let Some(response) = response {
            stdout.write_all(response.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        map_response, request_id, transport_failure_response, trimmed_token, DEFAULT_MCP_URL,
    };
    use serde_json::{json, Value};

    #[test]
    fn trailing_crlf_and_spaces_trim_but_interior_whitespace_fails_closed() {
        assert_eq!(
            trimmed_token("abc123\r\n".to_owned()).as_deref(),
            Some("abc123")
        );
        assert_eq!(
            trimmed_token("abc123  \r\n".to_owned()).as_deref(),
            Some("abc123")
        );
        // Interior whitespace is preserved, so the server rejects it.
        assert_eq!(
            trimmed_token("abc 123\r\n".to_owned()).as_deref(),
            Some("abc 123")
        );
        assert_eq!(trimmed_token(" \r\n".to_owned()), None);
        assert_eq!(trimmed_token(String::new()), None);
    }

    #[test]
    fn default_url_matches_standalone_default_port() {
        assert_eq!(DEFAULT_MCP_URL, "http://127.0.0.1:9013/mcp");
    }

    #[test]
    fn empty_body_synthesizes_error_for_requests_and_silences_notifications() {
        let request = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        // Empty body for a request (any status, incl. 202/413/5xx):
        // synthesized -32003 under the request id, never silence.
        for body in ["", "  \r\n"] {
            let parsed: Value =
                serde_json::from_str(&map_response(request, body).expect("synthesized error"))
                    .expect("error json");
            assert_eq!(parsed["id"], 1);
            assert_eq!(parsed["error"]["code"], -32003);
            assert_eq!(
                parsed["error"]["message"],
                "memory-atlas backend unavailable"
            );
        }
        // Notifications are silent whatever the body, even a 401 error.
        let notification = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        let auth_error = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32001,"message":"insufficient scope or invalid credential"}}"#;
        assert_eq!(map_response(notification, ""), None);
        assert_eq!(map_response(notification, auth_error), None);
        // Non-empty bodies for requests pass through unchanged,
        // including a 401 JSON-RPC error body.
        let body = r#"{"jsonrpc":"2.0","id":1,"result":{}}"#;
        assert_eq!(map_response(request, body).as_deref(), Some(body));
        let auth_error = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32001,"message":"insufficient scope or invalid credential"}}"#;
        assert_eq!(
            map_response(request, auth_error).as_deref(),
            Some(auth_error)
        );
    }

    #[test]
    fn transport_failure_keeps_request_id_and_suppresses_notifications() {
        let with_id = transport_failure_response(r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#)
            .expect("synthesized error");
        let parsed: Value = serde_json::from_str(&with_id).expect("error json");
        assert_eq!(
            parsed,
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "error": { "code": -32003, "message": "memory-atlas backend unavailable" }
            })
        );
        // Unparseable input and notifications without an id stay silent.
        for line in ["{not json", r#"{"jsonrpc":"2.0","method":"ping"}"#] {
            assert_eq!(transport_failure_response(line), None, "{line}");
        }
        assert_eq!(
            request_id(r#"{"id":"abc","method":"ping"}"#),
            Some(Value::String("abc".to_owned()))
        );
        assert_eq!(request_id(r#"{"jsonrpc":"2.0","method":"ping"}"#), None);
    }
}
