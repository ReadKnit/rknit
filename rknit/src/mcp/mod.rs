//! ReadKnit as a Model Context Protocol server over stdio. An assistant uses
//! it to find the pages of a site, fetch them into a book, read the book and
//! export it. It is a client of the core like any other: see `CONTEXT.md`,
//! under *What a client does*. `rknit mcp` runs it.

mod server;
#[cfg(test)]
mod tests;
mod tools;

use rknit_core::web::Downloader;
use rmcp::transport::stdio;
use rmcp::ServiceExt;
use std::sync::Arc;

/// Serves the library at `library` over standard input and output until
/// the client closes the connection. The tools download through
/// `downloader`. Standard output carries only the protocol. The server's
/// own messages go to standard error.
pub fn serve(library: String, downloader: Arc<dyn Downloader>) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|problem| problem.to_string())?;
    runtime.block_on(async {
        eprintln!("rknit mcp: serving the library at {}", library);
        let serving = server::ReadKnit::new(library, downloader)
            .serve(stdio())
            .await
            .map_err(|problem| format!("the client did not start the protocol: {}", problem))?;
        serving
            .waiting()
            .await
            .map(|_| ())
            .map_err(|problem| problem.to_string())
    })
}
