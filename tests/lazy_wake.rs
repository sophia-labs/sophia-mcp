//! The cloud-4 front door (edge E11, items M1 and M2): a personal API key, a
//! graph that sleeps until its first tool call, and a bounded retry while a
//! sleeping graph wakes. The upstream is a wiremock server shaped like the
//! door: a control plane that may refuse keys, and an owner-qualified cell
//! path whose sleeping answer is HTTP 503 `graph_waking` with `retry-after`
//! (`cloudflare/door/src/graphcell/cell.mjs`, `awake`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sophia_mcp::backend::{AuthHeaders, Backend, GatewayBackend, GatewayOptions};
use sophia_mcp::mcp::{method as rpc, JsonRpcRequest};
use sophia_mcp::server::handle_request;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// Made up; shaped like `sph_ak1_<26 base32>_<43 base64url>`.
const KEY: &str = "sph_ak1_ABCDEFGHIJKLMNOPQRSTUVWXYZ_abcdefghijklmnopqrstuvwxyz0123456789ABC";
const OWNER: &str = "user:owner-sub";
const OWNER_PATH: &str = "user%3Aowner-sub";

fn bearer() -> String {
    format!("Bearer {KEY}")
}

fn key_auth() -> AuthHeaders {
    AuthHeaders {
        bearer: Some(KEY.into()),
        ..Default::default()
    }
}

/// What `sophia-mcp --api-key` builds: lazy, no `activate`, a catalogue copy,
/// a control plane that may refuse the key.
fn key_opts(cache: Option<std::path::PathBuf>) -> GatewayOptions {
    GatewayOptions {
        activation_timeout: Duration::from_secs(3),
        activation_poll: Duration::from_millis(20),
        request_timeout: Duration::from_secs(5),
        unified_mcp_fallback: false,
        allow_insecure_http: false,
        kick_on_connect: false,
        use_activate: false,
        catalog_cache: cache,
        control_optional: true,
    }
}

fn rpc_ok(result: Value) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_json(json!({ "jsonrpc": "2.0", "id": "x", "result": result }))
}

/// The door's answer for a graph whose engine is still starting.
fn waking() -> ResponseTemplate {
    ResponseTemplate::new(503)
        .insert_header("retry-after", "2")
        .set_body_json(json!({
            "error": "the graph is waking: its engine is starting; retry shortly",
            "code": "graph_waking",
            "activation": { "state": "starting" }
        }))
}

fn cell_path(graph: &str) -> String {
    format!("/o/{OWNER_PATH}/g/{graph}/mcp")
}

fn activate_path(graph: &str) -> String {
    format!("/o/{OWNER_PATH}/g/{graph}/activate")
}

/// A control plane that serves this key (and only this key for `list_graphs`).
async fn mount_control(server: &MockServer, graphs: &[&str]) {
    let rows: Vec<Value> = graphs
        .iter()
        .map(|g| json!({ "owner": OWNER, "graphId": g, "lifecycleState": "active" }))
        .collect();
    Mock::given(method("POST"))
        .and(path("/control/mcp"))
        .and(header("authorization", bearer().as_str()))
        .and(body_partial_json(
            json!({ "method": "tools/call", "params": { "name": "list_graphs" } }),
        ))
        .respond_with(rpc_ok(json!({ "content": [], "structuredContent": rows })))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/control/mcp"))
        .and(body_partial_json(json!({ "method": "tools/list" })))
        .respond_with(rpc_ok(json!({ "tools": [
            { "name": "list_graphs", "inputSchema": { "type": "object" } }
        ]})))
        .mount(server)
        .await;
}

/// A control plane that refuses a key, as the door does today.
async fn mount_control_refusing_keys(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/control/mcp"))
        .respond_with(ResponseTemplate::new(403).set_body_json(
            json!({ "error": "forbidden", "message": "API key route is not permitted" }),
        ))
        .mount(server)
        .await;
}

/// A graph that is awake: initialize, tools/list and tools/call answer, but
/// only to this key.
async fn mount_awake_cell(server: &MockServer, graph: &str) {
    for (m, result) in [
        (
            "initialize",
            json!({ "protocolVersion": "2025-03-26", "capabilities": { "tools": {} },
                    "serverInfo": { "name": "gardend", "version": "0.0" } }),
        ),
        (
            "tools/list",
            json!({ "tools": [
                { "name": "search_documents", "inputSchema": { "type": "object", "properties": {} } }
            ]}),
        ),
        (
            "tools/call",
            json!({ "content": [], "structuredContent": { "cell": graph } }),
        ),
    ] {
        Mock::given(method("POST"))
            .and(path(cell_path(graph)))
            .and(header("authorization", bearer().as_str()))
            .and(body_partial_json(json!({ "method": m })))
            .respond_with(rpc_ok(result))
            .mount(server)
            .await;
    }
}

/// Answers `before` for the first `n` requests, then `after`.
struct FlipAfter {
    n: usize,
    seen: AtomicUsize,
    before: ResponseTemplate,
    after: ResponseTemplate,
}

impl Respond for FlipAfter {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        if self.seen.fetch_add(1, Ordering::SeqCst) < self.n {
            self.before.clone()
        } else {
            self.after.clone()
        }
    }
}

/// Requests that reached any graph path (`/o/{owner}/g/{graph}/...`).
async fn graph_requests(server: &MockServer) -> usize {
    requests_to(server, "/g/").await
}

async fn requests_to(server: &MockServer, needle: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|r| r.url.path().contains(needle))
        .count()
}

async fn client_calls(gw: &GatewayBackend, name: &str, arguments: Value) -> Value {
    let req = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(1)),
        method: rpc::TOOLS_CALL.into(),
        params: json!({ "name": name, "arguments": arguments }),
    };
    let resp = handle_request(gw, req)
        .await
        .expect("a request gets a reply");
    assert!(resp.error.is_none(), "unexpected error: {:?}", resp.error);
    resp.result.unwrap()
}

async fn connect_with(
    server: &MockServer,
    owner: Option<&str>,
    opts: GatewayOptions,
) -> anyhow::Result<GatewayBackend> {
    GatewayBackend::connect_for_graph(&server.uri(), owner, "notes", key_auth(), opts).await
}

fn temp_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("sophia-mcp-lazy-wake-{}", uuid::Uuid::new_v4()))
}

fn tool_names(list: &Value) -> Vec<String> {
    list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

// ------------------------------------------------------------------ M1: lazy

#[tokio::test]
async fn startup_makes_no_request_to_any_graph() {
    let server = MockServer::start().await;
    mount_control(&server, &["notes"]).await;

    let gw = connect_with(&server, Some(OWNER), key_opts(None))
        .await
        .unwrap();
    // The stdio handshake is answered locally.
    let init = gw
        .initialize(json!({ "protocolVersion": "2025-03-26", "capabilities": {},
                            "clientInfo": { "name": "t", "version": "0" } }))
        .await
        .unwrap();
    assert_eq!(init["serverInfo"]["name"], json!("sophia-mcp"));

    assert_eq!(
        graph_requests(&server).await,
        0,
        "a graph was touched at start"
    );
    assert_eq!(requests_to(&server, "/activate").await, 0);
    // Only the control plane answered, once, for the listing.
    assert_eq!(requests_to(&server, "/control/mcp").await, 1);
}

#[tokio::test]
async fn the_connect_time_kick_is_still_there_behind_warm() {
    let server = MockServer::start().await;
    mount_control(&server, &["notes"]).await;
    Mock::given(method("POST"))
        .and(path(activate_path("notes")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "ready": true })))
        .expect(1)
        .mount(&server)
        .await;
    let opts = GatewayOptions {
        kick_on_connect: true,
        use_activate: true,
        ..key_opts(None)
    };
    connect_with(&server, Some(OWNER), opts).await.unwrap();
    server.verify().await;
    // The kick is the only graph request: nothing went to the cell path.
    assert_eq!(graph_requests(&server).await, 1);
    assert_eq!(requests_to(&server, "/mcp").await, 1, "control probe only");
}

#[tokio::test]
async fn with_activate_available_the_first_call_posts_it_once_and_not_before() {
    let server = MockServer::start().await;
    mount_control(&server, &["notes"]).await;
    mount_awake_cell(&server, "notes").await;
    Mock::given(method("POST"))
        .and(path(activate_path("notes")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "ready": true })))
        .mount(&server)
        .await;
    let opts = GatewayOptions {
        use_activate: true,
        ..key_opts(None)
    };
    let gw = connect_with(&server, Some(OWNER), opts).await.unwrap();
    assert_eq!(requests_to(&server, "/activate").await, 0);
    client_calls(&gw, "search_documents", json!({})).await;
    assert_eq!(requests_to(&server, "/activate").await, 1);
}

#[tokio::test]
async fn a_control_tool_never_wakes_the_graph() {
    let server = MockServer::start().await;
    mount_control(&server, &["notes"]).await;
    let gw = connect_with(&server, Some(OWNER), key_opts(None))
        .await
        .unwrap();
    let out = client_calls(&gw, "control_list_graphs", json!({})).await;
    assert!(out["structuredContent"].is_object(), "got: {out}");
    assert_eq!(graph_requests(&server).await, 0, "a control call woke it");
}

#[tokio::test]
async fn a_saved_catalogue_answers_tools_list_while_the_graph_sleeps_and_the_first_call_wakes_it() {
    let server = MockServer::start().await;
    mount_control(&server, &["notes"]).await;
    mount_awake_cell(&server, "notes").await;
    let dir = temp_dir();

    // One awake session saves the catalogue.
    let first = connect_with(&server, Some(OWNER), key_opts(Some(dir.clone())))
        .await
        .unwrap();
    first.list_tools(json!({})).await.unwrap();
    let after_first = graph_requests(&server).await;
    assert!(after_first >= 2, "the first-ever list wakes the graph");

    // The next client lists tools at start: nothing reaches the graph.
    let second = connect_with(&server, Some(OWNER), key_opts(Some(dir.clone())))
        .await
        .unwrap();
    let listed = second.list_tools(json!({})).await.unwrap();
    assert_eq!(
        graph_requests(&server).await,
        after_first,
        "tools/list woke the graph"
    );
    let names = tool_names(&listed);
    assert!(names.contains(&"search_documents".to_string()), "{names:?}");
    assert!(
        names.contains(&"control_list_graphs".to_string()),
        "{names:?}"
    );

    // The first tool call is what wakes it.
    let out = client_calls(&second, "search_documents", json!({})).await;
    assert_eq!(out["structuredContent"]["cell"], json!("notes"));
    assert!(graph_requests(&server).await > after_first);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn without_a_saved_catalogue_tools_list_goes_to_the_graph() {
    let server = MockServer::start().await;
    mount_control(&server, &["notes"]).await;
    mount_awake_cell(&server, "notes").await;
    let gw = connect_with(&server, Some(OWNER), key_opts(None))
        .await
        .unwrap();
    let listed = gw.list_tools(json!({})).await.unwrap();
    assert!(tool_names(&listed).contains(&"search_documents".to_string()));
    assert!(graph_requests(&server).await > 0);
}

// ----------------------------------------------- the wake is a bounded retry

#[tokio::test]
async fn the_first_call_wakes_a_sleeping_graph_and_retries_within_the_bound() {
    let server = MockServer::start().await;
    mount_control(&server, &["notes"]).await;
    // `initialize` answers 503 graph_waking twice, then the engine is up.
    Mock::given(method("POST"))
        .and(path(cell_path("notes")))
        .and(body_partial_json(json!({ "method": "initialize" })))
        .respond_with(FlipAfter {
            n: 2,
            seen: AtomicUsize::new(0),
            before: waking(),
            after: rpc_ok(json!({ "serverInfo": { "name": "gardend" } })),
        })
        .mount(&server)
        .await;
    for (m, result) in [
        (
            "tools/list",
            json!({ "tools": [{ "name": "search_documents" }] }),
        ),
        (
            "tools/call",
            json!({ "content": [], "structuredContent": { "woke": true } }),
        ),
    ] {
        Mock::given(method("POST"))
            .and(path(cell_path("notes")))
            .and(body_partial_json(json!({ "method": m })))
            .respond_with(rpc_ok(result))
            .mount(&server)
            .await;
    }
    // The door refuses a key on `activate`: it must never be called.
    Mock::given(method("POST"))
        .and(path(activate_path("notes")))
        .respond_with(ResponseTemplate::new(403))
        .expect(0)
        .mount(&server)
        .await;

    let gw = connect_with(&server, Some(OWNER), key_opts(None))
        .await
        .unwrap();
    assert_eq!(graph_requests(&server).await, 0);

    let started = Instant::now();
    let out = client_calls(&gw, "search_documents", json!({})).await;
    assert_eq!(out["structuredContent"]["woke"], json!(true));
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
    // Three probes (two 503, one answer); the catalogue and the call follow
    // on the proven session without waiting again.
    assert_eq!(gw.last_wait_polls(), 3);
    server.verify().await;
}

#[tokio::test]
async fn a_graph_that_never_wakes_gives_up_inside_the_bound_and_says_what_it_saw() {
    let server = MockServer::start().await;
    mount_control(&server, &["notes"]).await;
    Mock::given(method("POST"))
        .and(path(cell_path("notes")))
        .respond_with(waking())
        .mount(&server)
        .await;
    let opts = GatewayOptions {
        activation_timeout: Duration::from_millis(400),
        ..key_opts(None)
    };
    let gw = connect_with(&server, Some(OWNER), opts).await.unwrap();

    let started = Instant::now();
    let err = gw
        .call_tool(json!({ "name": "search_documents", "arguments": {} }))
        .await
        .err()
        .expect("a graph that never wakes is an error");
    let text = format!("{err:#}");
    assert!(text.contains("not routable"), "{text}");
    assert!(
        text.contains("graph_waking") || text.contains("503"),
        "{text}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(requests_to(&server, "/activate").await, 0);
}

// -------------------------------------------------------- the key, as sent

#[tokio::test]
async fn the_key_is_sent_as_a_bearer_and_nothing_else_names_a_user() {
    let server = MockServer::start().await;
    // These mocks match only with the exact bearer: a request without it is a 404.
    mount_control(&server, &["notes"]).await;
    mount_awake_cell(&server, "notes").await;
    let gw = connect_with(&server, Some(OWNER), key_opts(None))
        .await
        .unwrap();
    client_calls(&gw, "search_documents", json!({})).await;
    client_calls(&gw, "control_list_graphs", json!({})).await;

    let seen = server.received_requests().await.unwrap();
    assert!(seen.len() >= 5, "saw {}", seen.len());
    for r in &seen {
        assert_eq!(
            r.headers.get("authorization").map(|v| v.to_str().unwrap()),
            Some(bearer().as_str()),
            "{} {}",
            r.method,
            r.url.path()
        );
        assert!(r.headers.get("x-pn-on-behalf-of").is_none());
        assert!(r.headers.get("x-user-id").is_none());
        // The owner rides in the path, percent-encoded, as the door routes it.
        if r.url.path().contains("/g/") {
            assert!(r
                .url
                .path()
                .starts_with(&format!("/o/{OWNER_PATH}/g/notes/")));
        }
    }
}

#[tokio::test]
async fn the_owner_is_taken_from_the_listing_when_it_is_not_given() {
    let server = MockServer::start().await;
    mount_control(&server, &["notes"]).await;
    let gw = connect_with(&server, None, key_opts(None)).await.unwrap();
    assert_eq!(gw.owner(), OWNER);
    assert_eq!(
        gw.mcp_url_for("notes"),
        format!("{}{}", server.uri(), cell_path("notes"))
    );
    assert_eq!(graph_requests(&server).await, 0);
}

#[tokio::test]
async fn an_owner_that_cannot_be_discovered_is_a_named_error_not_a_guess() {
    let server = MockServer::start().await;
    mount_control(&server, &["other"]).await;
    let err = connect_with(&server, None, key_opts(None))
        .await
        .err()
        .expect("a graph that is not listed has no owner to discover");
    assert!(
        format!("{err:#}").contains("not in this identity's list_graphs"),
        "{err:#}"
    );
}

// ------------------------------- a door that refuses keys on the control plane

#[tokio::test]
async fn a_403_from_the_control_plane_leaves_the_cell_tools_working() {
    let server = MockServer::start().await;
    mount_control_refusing_keys(&server).await;
    mount_awake_cell(&server, "notes").await;

    let gw = connect_with(&server, Some(OWNER), key_opts(None))
        .await
        .unwrap();
    assert!(!gw.has_control());
    assert_eq!(graph_requests(&server).await, 0);

    let listed = gw.list_tools(json!({})).await.unwrap();
    assert_eq!(
        tool_names(&listed),
        vec!["search_documents".to_string()],
        "no control_* tools"
    );
    let out = client_calls(&gw, "search_documents", json!({})).await;
    assert_eq!(out["structuredContent"]["cell"], json!("notes"));

    // Another graph needs the listing, which this credential may not read.
    let err = gw
        .call_tool(json!({ "name": "search_documents", "arguments": { "graph_id": "elsewhere" } }))
        .await
        .err()
        .expect("routing to a sibling needs the control plane");
    assert!(format!("{err:#}").contains("--graph elsewhere"), "{err:#}");
    assert_eq!(requests_to(&server, "/g/elsewhere").await, 0);
}

#[tokio::test]
async fn a_403_without_an_owner_says_to_pass_one_and_is_fatal_unless_allowed() {
    let server = MockServer::start().await;
    mount_control_refusing_keys(&server).await;

    let err = connect_with(&server, None, key_opts(None))
        .await
        .err()
        .expect("no owner and no listing");
    assert!(format!("{err:#}").contains("--owner"), "{err:#}");

    let strict = GatewayOptions {
        control_optional: false,
        ..key_opts(None)
    };
    let err = connect_with(&server, Some(OWNER), strict)
        .await
        .err()
        .expect("a refusal is fatal unless the caller allows it");
    assert!(format!("{err:#}").contains("403"), "{err:#}");
}
