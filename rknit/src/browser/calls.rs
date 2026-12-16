//! Requests sent by the browser extension to the native messaging host.
//! Except for `Library` (which returns the library file path), each variant
//! maps to a library operation whose response matches `rknit-wasm`'s `Library`
//! with identical field names.

use crate::browser::wire::Payload;
use rknit_core::contract::{Error, Result};
use rknit_core::ir::{Details, Document};
use rknit_core::{FetchInto, Library};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// JSON request header (`{method, ...}`) with method parameters.
#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "camelCase")]
enum Call {
    /// Returns the path of the library file served by this host, so other
    /// clients (such as an MCP assistant) can open the same library.
    Library,
    McpScope,
    SetMcpScope {
        filter: String,
        ids: Vec<i64>,
    },
    AllowAllMcp,
    Documents,
    Outline {
        id: i64,
    },
    Search {
        query: String,
        limit: u32,
    },
    UpdateDetails {
        id: i64,
        details: Details,
    },
    DeleteDocument {
        id: i64,
    },
    /// Returns a full document with its image bytes sent as payload attachments.
    Document {
        id: i64,
    },
    /// Stores a document fetched by the extension (image bytes are sent as
    /// payload attachments). Replaces `replacing` if set, or creates a new
    /// document using `details`.
    Store {
        document: Document,
        #[serde(default)]
        replacing: Option<i64>,
        #[serde(default)]
        details: Details,
        /// Serialized origin metadata stored with the document.
        #[serde(default)]
        source: String,
    },
    /// Stores the result of retrying missing items for document `id`.
    StoreMissingRead {
        id: i64,
        document: Document,
    },
}

/// Attaches raw image bytes from the payload to `document`'s asset entries.
fn with_images(mut document: Document, images: Vec<Vec<u8>>) -> Result<Document> {
    if images.len() != document.assets.len() {
        return Err(Error::new(format!(
            "Document expects {} images, but {} attachments were received",
            document.assets.len(),
            images.len()
        )));
    }
    for (asset, image) in document.assets.iter_mut().zip(images) {
        asset.data = image;
    }
    Ok(document)
}

fn head(answer: impl Serialize) -> Result<Value> {
    serde_json::to_value(answer).map_err(|problem| Error::new(problem.to_string()))
}

/// Dispatches `question` against the library at `path` and returns the encoded response.
pub fn answer(path: &str, question: Payload) -> Result<Payload> {
    let call: Call = serde_json::from_value(question.head)
        .map_err(|problem| Error::new(format!("Unsupported request from browser extension: {}", problem)))?;
    let mut library = Library::open(path)?;
    let mut images = vec![];
    let result = match call {
        Call::Library => head(path)?,
        Call::McpScope => head(library.mcp_scope()?)?,
        Call::SetMcpScope { filter, ids } => head(library.set_mcp_scope(Some((&filter, &ids)))?)?,
        Call::AllowAllMcp => head(library.set_mcp_scope(None)?)?,
        Call::Documents => head(library.documents()?)?,
        Call::Outline { id } => head(library.outline(id)?)?,
        Call::Search { query, limit } => head(library.search(&query, limit)?)?,
        Call::UpdateDetails { id, details } => head(library.update_details(id, &details)?)?,
        Call::DeleteDocument { id } => head(library.delete_document(id)?)?,
        Call::Document { id } => {
            let mut document = library.document(id)?;
            images = document
                .assets
                .iter_mut()
                .map(|asset| std::mem::take(&mut asset.data))
                .collect();
            head(document)?
        }
        Call::Store {
            document,
            replacing,
            details,
            source,
        } => {
            let document = with_images(document, question.images)?;
            let into = match replacing {
                Some(id) => FetchInto::Replacing(id),
                None => FetchInto::NewDocument(&details),
            };
            head(library.store(&document, into, &source)?)?
        }
        Call::StoreMissingRead { id, document } => {
            let document = with_images(document, question.images)?;
            library.store_missing_read(id, &document)?;
            head(&document.missing)?
        }
    };
    Ok(Payload {
        head: json!({ "result": result }),
        images,
    })
}

/// Returns the response to a failed request: the cause and its code.
pub fn failure(error: Error) -> Payload {
    Payload {
        head: json!({ "error": { "message": error.cause, "code": error.code } }),
        images: vec![],
    }
}
