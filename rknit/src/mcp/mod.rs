//! Model Context Protocol (MCP) server over stdio (`rknit mcp`). Lets an AI
//! assistant discover tables of contents, fetch web pages into the local
//! library, search and read sections, and export books.

mod server;
#[cfg(test)]
mod tests;
mod tools;

use rknit_core::web::Downloader;
use rmcp::transport::stdio;
use rmcp::ServiceExt;
use std::sync::Arc;

/// Serves `library` over stdio until the client closes the connection, routing
/// network requests through `downloader`. Stdout is reserved for MCP protocol
/// messages; server diagnostics go to stderr.
pub fn serve(library: String, downloader: Arc<dyn Downloader>) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|problem| problem.to_string())?;
    runtime.block_on(async {
        eprintln!("rknit mcp: serving library {}", library);
        let serving = server::ReadKnit::new(library, downloader)
            .serve(stdio())
            .await
            .map_err(|problem| format!("Failed to initialize MCP session: {}", problem))?;
        serving
            .waiting()
            .await
            .map(|_| ())
            .map_err(|problem| problem.to_string())
    })
}
