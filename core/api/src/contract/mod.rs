//! The interfaces the core uses to reach its components, defined over the IR
//! (`ir`). A `Source` reads an input into a `Document` and reports its
//! progress to a `ProgressTracker`. A renderer, which is a plugin (`plugin`),
//! writes a document to an `Output`. A source and a renderer depend only on
//! this crate. The core does not name any source or renderer.
//!
//! Besides the traits, this module provides:
//!
//! - the document helpers that sources and renderers share (`document`): a
//!   document's sections in reading order and the text of its content;
//! - the utilities that renderers share: the links between sections (`Links`)
//!   and a zip writer (`ZipArchive`).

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
