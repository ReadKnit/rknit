//! Read-only MCP server over stdio.

mod server;
mod tools;
use rmcp::transport::stdio;
use rmcp::ServiceExt;
pub use tools::{Query, Source};

pub fn serve(source: Source) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|problem| problem.to_string())?;
    runtime.block_on(async {
        let serving = server::ReadKnit::new(source)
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
