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
pub use links::{page_key, unwrap_missing_local_links, Links, Target};
pub use progress::*;
pub use render::*;
pub use source::Source;

pub type Result<T> = std::result::Result<T, Error>;
