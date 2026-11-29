//! MCP tool profiles: `sophia mcp --tools <profile>` (env
//! `SOPHIA_MCP_TOOLS`). Every agent that connects pays for `tools/list` in
//! context before it does anything; the engine lists about 134 tools
//! (~168 KB of JSON). A profile filters that list to the tools the daily
//! loop needs, in the proxy: tool schemas pass through untouched, only the
//! list is shortened, and a call to a tool outside the profile is refused
//! with a JSON-RPC error that names the profile and says how to get it.
//!
//! The profiles live here and nowhere else. sophia's own tools (the agent
//! and mode controls, `sophia_*`) are never filtered.

use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

use super::Backend;

/// The daily loop the skill teaches: find, read, write, append, query.
/// Each name is a real engine tool (r4's `tools/list`); `control_list_graphs`
/// is the same listing under a gateway's control plane.
pub const DAILY: &[&str] = &[
    // Which graphs exist: the first question in any session.
    "list_graphs",
    "control_list_graphs",
    // Orientation for one graph (recent documents, workspace summary); the
    // light one (553 bytes) rather than context_bundle (1208).
    "quick_orient",
    // The documents in a graph (ids and titles, never bodies).
    "list_documents",
    // Folders and order, when a task is about where things are.
    "get_workspace",
    // Read a document (markdown or xml, paged).
    "read_document",
    // Create or replace a document.
    "write_document",
    // Append to (or insert into) a document without rewriting it.
    "insert_blocks",
    // Search document text (lexical, hybrid when an index exists).
    "search_blocks",
    // Ask the graph's RDF anything.
    "sparql_query",
];

/// The read-only part of [`DAILY`].
pub const READ: &[&str] = &[
    "list_graphs",
    "control_list_graphs",
    "quick_orient",
    "list_documents",
    "get_workspace",
    "read_document",
    "search_blocks",
    "sparql_query",
];

/// A named profile. `All` filters nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    All,
    Daily,
    Read,
}

impl Profile {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim() {
            "all" | "" => Ok(Profile::All),
            "daily" => Ok(Profile::Daily),
            "read" => Ok(Profile::Read),
            other => Err(format!(
                "unknown tool profile {other:?}: use all, daily or read"
            )),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Profile::All => "all",
            Profile::Daily => "daily",
            Profile::Read => "read",
        }
    }
    /// The tools it allows; `None` for all.
    pub fn tools(self) -> Option<&'static [&'static str]> {
        match self {
            Profile::All => None,
            Profile::Daily => Some(DAILY),
            Profile::Read => Some(READ),
        }
    }
    pub fn allows(self, tool: &str) -> bool {
        tool.starts_with("sophia_") || self.tools().is_none_or(|t| t.contains(&tool))
    }
}

/// A call to a tool outside the active profile.
#[derive(Debug, thiserror::Error)]
#[error("the tool {tool} is not in this server's MCP tool profile {profile:?}; start `sophia mcp --tools all` (or set SOPHIA_MCP_TOOLS=all) to reach it")]
pub struct NotInProfile {
    pub tool: String,
    pub profile: &'static str,
}

/// Wraps any backend with a profile.
pub struct ProfileBackend {
    inner: Arc<dyn Backend>,
    profile: Profile,
}

impl ProfileBackend {
    pub fn wrap(inner: Arc<dyn Backend>, profile: Profile) -> Arc<dyn Backend> {
        if profile == Profile::All {
            return inner;
        }
        Arc::new(ProfileBackend { inner, profile })
    }
}

/// Keep only the tools `profile` allows, leaving each tool object untouched.
pub fn filter_list(mut result: Value, profile: Profile) -> Value {
    if let Some(tools) = result.get_mut("tools").and_then(Value::as_array_mut) {
        tools.retain(|t| t["name"].as_str().is_some_and(|n| profile.allows(n)));
    }
    result
}

#[async_trait]
impl Backend for ProfileBackend {
    async fn initialize(&self, params: Value) -> anyhow::Result<Value> {
        self.inner.initialize(params).await
    }

    async fn list_tools(&self, params: Value) -> anyhow::Result<Value> {
        // Follow the upstream's pages so a filtered list is never cut short
        // by a page boundary; one filtered page goes back.
        let mut result = self.inner.list_tools(params).await?;
        let mut all: Vec<Value> = result["tools"].as_array().cloned().unwrap_or_default();
        let mut guard = 0;
        while let Some(cursor) = result.get("nextCursor").filter(|c| !c.is_null()).cloned() {
            guard += 1;
            if guard > 100 {
                break;
            }
            result = self.inner.list_tools(json!({"cursor": cursor})).await?;
            all.extend(result["tools"].as_array().cloned().unwrap_or_default());
        }
        let mut out = json!({ "tools": all });
        if let Some(obj) = result.as_object() {
            for (k, v) in obj {
                if k != "tools" && k != "nextCursor" {
                    out[k] = v.clone();
                }
            }
        }
        Ok(filter_list(out, self.profile))
    }

    async fn call_tool(&self, params: Value) -> anyhow::Result<Value> {
        let name = params["name"].as_str().unwrap_or("").to_string();
        if !self.profile.allows(&name) {
            return Err(NotInProfile {
                tool: name,
                profile: self.profile.name(),
            }
            .into());
        }
        self.inner.call_tool(params).await
    }

    fn take_notifications(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<Value>> {
        self.inner.take_notifications()
    }

    async fn shutdown(&self) {
        self.inner.shutdown().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_filter_by_name_and_keep_sophia_tools() {
        let list = json!({"tools": [
            {"name": "read_document", "inputSchema": {"x": 1}},
            {"name": "write_document"},
            {"name": "whiteboard_apply"},
            {"name": "sophia_agent_declare"}
        ]});
        let daily = filter_list(list.clone(), Profile::Daily);
        let names: Vec<&str> = daily["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["read_document", "write_document", "sophia_agent_declare"]
        );
        assert_eq!(
            daily["tools"][0]["inputSchema"],
            json!({"x": 1}),
            "schemas untouched"
        );
        let read = filter_list(list.clone(), Profile::Read);
        assert!(!read.to_string().contains("write_document"));
        assert_eq!(filter_list(list.clone(), Profile::All), list);
        assert!(
            READ.iter().all(|t| DAILY.contains(t)),
            "read is a subset of daily"
        );
        assert!(Profile::parse("everything").is_err());
    }
}
