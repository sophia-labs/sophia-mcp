//! The `Backend` trait — the seam every MCP backend implements, and which the
//! stdio server proxies to.
//!
//! There are three concrete backends:
//!   * [`RemoteHttp`] — a reqwest MCP client to one existing endpoint with auth
//!     headers. Used directly for an explicit `--backend <url>/mcp`, and reused
//!     internally by the local backend once garden's loopback is up.
//!   * [`LocalGarden`] — attaches to the engine serving the Sophia home (or
//!     starts `gardend serve` for it, left running), then delegates to a
//!     `RemoteHttp` pointed at its loopback `/mcp`. (`--backend local`)
//!   * [`GatewayBackend`] — a platform-next gateway base URL + `--owner` +
//!     `--graph`: the union of the gateway's control-plane tools and the bound
//!     graph's cell tools, `graph_id` routing to sibling graphs, and
//!     wait-for-routable across cell activation.
//!
//! All speak the identical MCP wire shape toward the agent.
//!
//! [`ComposedBackend`] wraps any of the above (`--sub <prefix>=<url>`,
//! repeatable) with additional namespaced sub-MCPs — independent HTTP MCP
//! servers whose tools are merged into the catalog under `<prefix>_<name>`.
//! It is a generalization of the `control_` merge `GatewayBackend` already
//! does for exactly one upstream; composition applies above any backend
//! without changing it.

use async_trait::async_trait;
use serde_json::Value;

mod remote;
pub use remote::{AuthHeaders, RemoteHttp};

pub mod gateway;
pub use gateway::{GatewayBackend, GatewayOptions};

pub mod local;
pub use local::LocalGarden;

pub mod composed;
pub use composed::ComposedBackend;

pub mod mode;
pub mod profile;
pub use mode::{ModeBackend, ModeOptions};

#[cfg(feature = "local-garden-lib")]
pub mod local_lib;

/// An upstream answered with a refusal or an error: a non-2xx HTTP status,
/// or a JSON-RPC `error`. Carried as the error itself (not only as text), so
/// a caller can decide by `http_status` and `rpc_code`: `sophia` maps HTTP
/// 403 and JSON-RPC -32003 (missing scope) and -32004 (bound to another
/// graph) to exit 4, and -32601 to exit 3. `Display` is the text the proxy
/// always printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamError {
    /// The non-2xx HTTP status, when that was the failure.
    pub http_status: Option<u16>,
    /// The JSON-RPC error code, when the reply carried one.
    pub rpc_code: Option<i64>,
    /// The JSON-RPC method that failed (`tools/call`, ...).
    pub method: String,
    /// The upstream's message (a JSON-RPC message) or its redacted body.
    pub message: String,
}

impl std::fmt::Display for UpstreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.http_status, self.rpc_code) {
            (Some(status), _) => {
                let reason = reqwest::StatusCode::from_u16(status)
                    .ok()
                    .and_then(|s| s.canonical_reason().map(|r| format!(" {r}")))
                    .unwrap_or_default();
                write!(
                    f,
                    "backend returned HTTP {status}{reason} for {}: {}",
                    self.method, self.message
                )
            }
            (None, Some(code)) => write!(
                f,
                "backend JSON-RPC error {code} for {}: {}",
                self.method, self.message
            ),
            (None, None) => write!(f, "backend error for {}: {}", self.method, self.message),
        }
    }
}

impl std::error::Error for UpstreamError {}

/// `tools/call` named a tool no upstream serves. The stdio server maps this to
/// a JSON-RPC `METHOD_NOT_FOUND` naming the tool (instead of a generic backend
/// error), so an agent can tell "no such tool" from "the tool failed".
#[derive(Debug, thiserror::Error)]
#[error("unknown tool: {0}")]
pub struct ToolNotFound(pub String);

/// A proxy target. Methods mirror the three MCP methods sophia-mcp forwards; tool
/// payloads stay as opaque `Value`s — garden owns the schema, sophia-mcp passes it
/// through.
#[async_trait]
// async_trait marks each method `#[must_use]` while its boxed future is already
// must-use; clippy 1.99 flags that as `double_must_use`.
#[allow(clippy::double_must_use)]
pub trait Backend: Send + Sync {
    /// Forward `initialize`. `client_params` is the agent's `initialize` params
    /// (capabilities, clientInfo). The backend returns the server's
    /// `initialize` result verbatim.
    async fn initialize(&self, client_params: Value) -> anyhow::Result<Value>;

    /// Forward `tools/list`. Returns the backend's result object, which contains
    /// the `tools` array (autopopulated catalog) and optional `nextCursor`.
    async fn list_tools(&self, params: Value) -> anyhow::Result<Value>;

    /// Forward `tools/call`. `params` is `{ name, arguments }`. Returns the
    /// backend's result object (`{ content, structuredContent, isError? }`).
    async fn call_tool(&self, params: Value) -> anyhow::Result<Value>;

    /// Server-initiated JSON-RPC notifications (e.g.
    /// `notifications/tools/list_changed`) for the stdio server to write
    /// between responses. Taken once by the server; `None` when the backend
    /// never notifies.
    fn take_notifications(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<Value>> {
        None
    }

    /// Release what this backend owns before the process exits. Called once
    /// by `main` after the stdio session ends (stdin closed, SIGINT or
    /// SIGTERM). Most backends own nothing; `LocalGarden --ephemeral` stops
    /// its private engine here. A shared local engine is left running.
    async fn shutdown(&self) {}
}
