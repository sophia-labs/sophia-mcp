//! Refusals reach `sophia`'s exit codes as a typed error from the remote
//! layer (`UpstreamError { http_status, rpc_code }`), not as text: a real
//! RemoteHttp call against a mock door, then `exit_code_for` on the error it
//! returns.

use std::time::Duration;

use serde_json::json;
use sophia_mcp::backend::{AuthHeaders, Backend, RemoteHttp, UpstreamError};
use sophia_mcp::sophia::exit_code_for;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn call_against(reply: ResponseTemplate) -> anyhow::Error {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(reply)
        .mount(&server)
        .await;
    let backend = RemoteHttp::new(
        format!("{}/mcp", server.uri()),
        AuthHeaders {
            bearer: Some("t".into()),
            ..Default::default()
        },
        Duration::from_secs(10),
        false,
    )
    .unwrap();
    backend
        .call_tool(json!({"name": "read_document", "arguments": {}}))
        .await
        .unwrap_err()
}

fn rpc_error(code: i64, message: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "jsonrpc": "2.0", "id": 1, "error": {"code": code, "message": message}
    }))
}

fn upstream(e: &anyhow::Error) -> &UpstreamError {
    e.chain()
        .find_map(|c| c.downcast_ref::<UpstreamError>())
        .expect("a typed UpstreamError")
}

#[tokio::test]
async fn http_403_is_exit_4() {
    let e = call_against(ResponseTemplate::new(403).set_body_string(
        r#"{"ok":false,"error":"loopback token missing required scope mcp.tools.call"}"#,
    ))
    .await;
    assert_eq!(upstream(&e).http_status, Some(403));
    assert_eq!(upstream(&e).rpc_code, None);
    assert_eq!(exit_code_for(&e), 4);
}

#[tokio::test]
async fn rpc_32003_missing_scope_is_exit_4() {
    let e = call_against(rpc_error(
        -32003,
        "loopback token missing required scope graphs.write",
    ))
    .await;
    assert_eq!(upstream(&e).rpc_code, Some(-32003));
    assert_eq!(exit_code_for(&e), 4);
}

#[tokio::test]
async fn rpc_32004_bound_to_another_graph_is_exit_4() {
    let e = call_against(rpc_error(
        -32004,
        "this token is bound to the graph \"notes\"; the call names another graph",
    ))
    .await;
    assert_eq!(upstream(&e).rpc_code, Some(-32004));
    assert_eq!(exit_code_for(&e), 4);
}

#[tokio::test]
async fn rpc_32601_not_offered_is_exit_3() {
    let e = call_against(rpc_error(-32601, "method not found")).await;
    assert_eq!(upstream(&e).rpc_code, Some(-32601));
    assert_eq!(exit_code_for(&e), 3);
}

#[tokio::test]
async fn other_failures_are_exit_1() {
    let e = call_against(ResponseTemplate::new(500).set_body_string("boom")).await;
    assert_eq!(upstream(&e).http_status, Some(500));
    assert_eq!(exit_code_for(&e), 1);
    let e = call_against(rpc_error(-32000, "document not found: d1")).await;
    assert_eq!(exit_code_for(&e), 1);
}
