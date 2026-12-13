//! Traits and shared utilities connecting ReadKnit's core to sources and
//! renderers. A `Source` reads content into a `Document` while reporting
//! progress to a `ProgressTracker`, and a `RendererPlugin` writes a `Document`
//! to an `Output`. Both depend only on this crate. The core names no renderer
//! and interacts with sources through the `Source` trait.
//!
//! Also provides shared document traversal helpers (`document`), cross-section
//! link localization (`Links`), Base64 encoding/decoding, and deterministic
//! zip creation (`ZipArchive`).

mod archive;
mod base64;
mod document;
mod error;
mod links;
mod progress;
mod render;
mod source;

pub use archive::ZipArchive;
pub use base64::{decode_base64, encode_base64};
pub use document::*;
pub use error::*;
pub use links::{page_key, Links, Target};
pub use progress::*;
pub use render::*;
pub use source::Source;

/// The result type of sources, renderers and the library: the requested
/// value, or the error that explains the failure.
pub type Result<T> = std::result::Result<T, Error>;
