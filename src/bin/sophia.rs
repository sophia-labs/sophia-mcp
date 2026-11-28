//! `sophia`: one command for a person's Sophia (see `src/sophia/mod.rs`).
//! `sophia mcp` is exactly `sophia-mcp`.

#[tokio::main]
async fn main() {
    let code = sophia_mcp::sophia::main().await;
    std::process::exit(code);
}
