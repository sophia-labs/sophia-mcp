//! sophia-mcp — a stdio MCP server that proxies Claude Code (and other MCP clients) to
//! a Mnemosyne/garden backend. Tools are autopopulated from the backend; sophia-mcp
//! never hardcodes graph tools. Garden owns those tools; sophia-mcp owns
//! identity, graph routing, and optional process-local mode controls.
//!
//! The same program is `sophia mcp`; see `src/app.rs`.

use sophia_mcp::app;
use sophia_mcp::config::Cli;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    app::init_tracing("info");
    app::run(Cli::parse_with_env()).await
}
