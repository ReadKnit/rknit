//! Native messaging bridge between a running browser profile and local MCP clients.

mod install;
#[cfg(unix)]
mod wire;
pub use install::{hosts_folder, install};
#[cfg(unix)]
pub use wire::{request, serve};

#[cfg(not(unix))]
pub fn serve() -> rknit_core::contract::Result<()> {
    Err(rknit_core::contract::Error::new(
        "Chrome sharing requires macOS or Linux",
    ))
}

#[cfg(not(unix))]
pub fn request(_: &str, _: &crate::mcp::Query) -> rknit_core::contract::Result<serde_json::Value> {
    serve().map(|_| serde_json::Value::Null)
}
