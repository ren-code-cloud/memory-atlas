//! Stdio smoke test for the `ma-mcp` bridge binary (MA-MCP-READY R1).
//!
//! The bridge owns no deployment state, so this test points it at a
//! tiny in-test HTTP server (one shared `TcpListener` thread) that
//! answers the MCP endpoint with canned JSON-RPC bodies, including the
//! `202` empty-body notification acknowledgement and an empty-body
//! error status for a request, which the bridge must turn into a
//! synthesized `-32003`. A second test points
//! the bridge at a closed port and asserts the sanitized `-32003`
//! transport-failure answer. Real server behaviour is covered by the
//! in-process HTTP endpoint tests in `mcp.rs`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{json, Value};

/// Serves the canned MCP answers until the listener is dropped by the
/// test process exit; each connection is handled inline (bridge sends
/// one request per connection because reqwest reuses nothing here).
/// Returns the port plus every `Authorization` header value received,
/// so the smoke test can assert the bridge sent its token verbatim.
fn spawn_canned_server() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind canned server");
    let port = listener.local_addr().expect("local addr").port();
    let captured_auth = Arc::new(Mutex::new(Vec::new()));
    let captured_in_thread = captured_auth.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
            let mut header = String::new();
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let done = line == "\r\n";
                        header.push_str(&line);
                        if done {
                            break;
                        }
                    }
                }
            }
            if let Some(authorization) = header.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("authorization")
                    .then(|| value.trim().to_owned())
            }) {
                captured_in_thread
                    .lock()
                    .expect("captured auth lock")
                    .push(authorization);
            }
            let content_length: usize = header
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let mut body = vec![0u8; content_length];
            let _ = reader.read_exact(&mut body);
            let request = String::from_utf8_lossy(&body).into_owned();
            let (status, payload) = if request.contains("notifications/initialized") {
                (202, String::new())
            } else if request.contains("tools/list") {
                (
                    200,
                    json!({ "jsonrpc": "2.0", "id": 2, "result": { "tools": [
                        {"name": "memory_search"}, {"name": "memory_context"},
                        {"name": "memory_get"}, {"name": "memory_list"},
                        {"name": "memory_history"}, {"name": "memory_propose"},
                        {"name": "repository_status"}, {"name": "index_status"}
                    ]}})
                    .to_string(),
                )
            } else if request.contains("initialize") {
                (
                    200,
                    json!({ "jsonrpc": "2.0", "id": 1, "result": {
                        "protocolVersion": "2024-11-05",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "memory-atlas", "version": "test" }
                    }})
                    .to_string(),
                )
            } else {
                (400, String::new())
            };
            let reason = if status == 200 {
                "OK"
            } else if status == 202 {
                "Accepted"
            } else {
                "Bad Request"
            };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    (port, captured_auth)
}

struct BridgeChild {
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    child: std::process::Child,
}

fn spawn_bridge(url: &str) -> BridgeChild {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ma-mcp"))
        .env("MEMORY_ATLAS_MCP_URL", url)
        .env("MEMORY_ATLAS_INTEGRATION_TOKEN", "smoke-token")
        // Legacy config must be accepted and ignored: this path does
        // not exist and the bridge must still run.
        .env(
            "MEMORY_ATLAS_DEPLOYMENT_ROOT",
            "Z:\\memory-atlas\\does-not-exist",
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ma-mcp bridge");
    let stdin = child.stdin.take().expect("stdin");
    let stdout = BufReader::new(child.stdout.take().expect("stdout"));
    BridgeChild {
        stdin,
        stdout,
        child,
    }
}

fn read_lines(bridge: &mut BridgeChild, count: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    while lines.len() < count {
        line.clear();
        let read = bridge.stdout.read_line(&mut line).expect("read response");
        if read == 0 {
            break;
        }
        lines.push(line.trim().to_owned());
    }
    lines
}

#[test]
fn bridge_forwards_initialize_tools_list_and_silences_notification() {
    let (port, captured_auth) = spawn_canned_server();
    let mut bridge = spawn_bridge(&format!("http://127.0.0.1:{port}/mcp"));

    let requests = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        // No canned answer: the server replies 400 with an empty body.
        // A request line must get a synthesized -32003, not silence.
        json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" }),
    ];
    for request in &requests {
        writeln!(bridge.stdin, "{request}").expect("write request");
    }
    bridge.stdin.flush().expect("flush requests");

    let lines = read_lines(&mut bridge, 3);
    drop(bridge.stdin);
    let status = bridge.child.wait().expect("wait for bridge exit");
    assert!(status.success(), "bridge must exit cleanly at EOF");
    assert_eq!(lines.len(), 3, "notification must stay silent: {lines:?}");

    // Every forwarded request carried the bridge token verbatim.
    let captured_auth = captured_auth.lock().expect("captured auth lock");
    assert_eq!(captured_auth.len(), requests.len(), "{captured_auth:?}");
    assert!(
        captured_auth
            .iter()
            .all(|value| value == "Bearer smoke-token"),
        "{captured_auth:?}"
    );
    drop(captured_auth);

    let init: Value = serde_json::from_str(&lines[0]).expect("initialize json");
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(init["result"]["serverInfo"]["name"], "memory-atlas");

    let list: Value = serde_json::from_str(&lines[1]).expect("tools/list json");
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str))
        .collect();
    assert_eq!(
        names,
        vec![
            "memory_search",
            "memory_context",
            "memory_get",
            "memory_list",
            "memory_history",
            "memory_propose",
            "repository_status",
            "index_status"
        ]
    );

    // Empty-body error status for a request: synthesized -32003 with id.
    let empty_error: Value = serde_json::from_str(&lines[2]).expect("synthesized error json");
    assert_eq!(
        empty_error,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "error": { "code": -32003, "message": "memory-atlas backend unavailable" }
        })
    );
}

#[test]
fn bridge_answers_unavailable_when_backend_down() {
    // Bind then drop to obtain a port nothing listens on.
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind probe");
        listener.local_addr().expect("local addr").port()
    };
    let mut bridge = spawn_bridge(&format!("http://127.0.0.1:{port}/mcp"));
    // A notification ahead of the request stays silent even when the
    // transport fails: only the request gets the -32003 line below.
    writeln!(
        bridge.stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .expect("write notification");
    writeln!(
        bridge.stdin,
        r#"{{"jsonrpc":"2.0","id":7,"method":"ping"}}"#
    )
    .expect("write request");
    bridge.stdin.flush().expect("flush request");

    let lines = read_lines(&mut bridge, 1);
    drop(bridge.stdin);
    let status = bridge.child.wait().expect("wait for bridge exit");
    assert!(status.success(), "bridge must exit cleanly at EOF");
    assert_eq!(lines.len(), 1, "{lines:?}");
    let parsed: Value = serde_json::from_str(&lines[0]).expect("error json");
    assert_eq!(
        parsed,
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "error": { "code": -32003, "message": "memory-atlas backend unavailable" }
        })
    );
}
