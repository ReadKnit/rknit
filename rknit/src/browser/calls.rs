//! The requests the extension makes to the library. Each one is a call on
//! the library, and its response matches what the extension's own library
//! (`rknit-wasm`'s `Library`) returns: the same fields with the same names.

use crate::browser::wire::Payload;
use rknit_core::contract::{Error, Result};
use rknit_core::ir::{Details, Document};
use rknit_core::{FetchInto, Library};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The head of a request: `{method, ...}`, with the method's parameters.
#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "camelCase")]
enum Call {
    /// Returns the path of the library file the host serves. Another client
    /// is given this path to use the same library.
    Library,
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
    /// Returns a whole document. Its images are attached to the response's head.
    Document {
        id: i64,
    },
    /// Stores a document that the extension read. Its images are attached to
    /// the request's head. The document replaces `replacing`, or is stored
    /// as a new one. For a new one, `details` holds the details the user set.
    Store {
        document: Document,
        #[serde(default)]
        replacing: Option<i64>,
        #[serde(default)]
        details: Details,
        /// Where the pages came from, stored with the document.
        #[serde(default)]
        source: String,
    },
    /// Stores the result of reading again what document `id` was missing.
    StoreMissingRead {
        id: i64,
        document: Document,
    },
}

/// Returns `document` with its images, which were sent as attachments.
fn with_images(mut document: Document, images: Vec<Vec<u8>>) -> Result<Document> {
    if images.len() != document.assets.len() {
        return Err(Error::new(format!(
            "The document has {} images, and {} came with it",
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

/// Returns the response to `question`, using the library at `path`.
pub fn answer(path: &str, question: Payload) -> Result<Payload> {
    let call: Call = serde_json::from_value(question.head).map_err(|problem| {
        Error::new(format!(
            "ReadKnit on this computer does not know what the extension asks: {}",
            problem
        ))
    })?;
    let mut library = Library::open(path)?;
    let mut images = vec![];
    let result = match call {
        Call::Library => head(path)?,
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
