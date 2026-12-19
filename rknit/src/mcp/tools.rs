use rknit_core::contract::{Error, Result};
use rknit_core::ir::Section;
use rknit_core::Library;
use rknit_plugins::markdown::{escape_text, Markdown};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
pub struct Book {
    #[schemars(description = "Book ID returned by `list_documents`.")]
    pub id: i64,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
pub struct SectionOfBook {
    #[schemars(description = "Book ID.")]
    pub id: i64,
    #[schemars(description = "1-based section index (`display_order`) from `get_document`.")]
    pub section: u16,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
pub struct ListDocuments {
    #[schemars(
        description = "Chrome only. Exact collection name from list_collections. Omit to list all shared books."
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
pub struct Search {
    #[schemars(
        description = "Space-separated search terms. A section matches when it contains every\n\
        term as a case- and accent-insensitive substring (\"torch\" matches\n\
        \"PyTorch\"). Terms shorter than three characters are ignored."
    )]
    pub query: String,
    #[schemars(
        description = "Chrome only. Exact collection name from list_collections. Omit to search all shared books."
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
    #[schemars(description = "Maximum number of matching sections to return (default: 20).")]
    pub limit: Option<u32>,
}

#[derive(Clone)]
pub enum Source {
    File(String),
    Chrome(Option<String>),
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum Query {
    ListCollections,
    ListDocuments(ListDocuments),
    GetDocument(Book),
    ReadSection(SectionOfBook),
    Search(Search),
}

// Keep the same public shape for files and older Chrome hosts.
fn project(query: &Query, mut value: Value) -> Value {
    fn compact(book: &mut Value, detail: bool) {
        if let Some(fields) = book.as_object_mut() {
            fields.retain(|key, value| {
                matches!(key.as_str(), "id" | "title" | "section_count")
                    || (key == "author" && value != "")
                    || (detail && key == "sections")
                    || (detail
                        && matches!(
                            key.as_str(),
                            "publisher" | "description" | "lang_code" | "missing" | "reserved"
                        )
                        && value != ""
                        && !value.as_array().is_some_and(Vec::is_empty))
            });
        }
    }
    match query {
        Query::ListDocuments(_) => {
            if let Some(books) = value.as_array_mut() {
                for book in books {
                    compact(book, false);
                }
            }
        }
        Query::GetDocument(_) => compact(&mut value, true),
        _ => {}
    }
    value
}

impl Source {
    pub fn read(&self, query: Query) -> Result<Value> {
        let section: Section = match self {
            Self::Chrome(id) => {
                let answer = crate::browser::request(id.as_deref(), &query)?;
                if !matches!(query, Query::ReadSection(_)) {
                    return Ok(project(&query, answer));
                }
                serde_json::from_value(answer).map_err(|e| Error::new(e.to_string()))?
            }
            Self::File(path) => {
                let library = Library::open_mcp(path)?;
                match query {
                    Query::ListCollections => return Err(Error::new("Collections require Chrome")),
                    Query::ListDocuments(ref filter) => {
                        if filter.collection.is_some() {
                            return Err(Error::new("Collection filtering requires Chrome"));
                        }
                        return Ok(project(&query, json!(library.documents()?)));
                    }
                    Query::GetDocument(ref book) => {
                        let mut summary = json!(library.summary(book.id)?);
                        summary["sections"] = json!(library.outline(book.id)?.sections);
                        return Ok(project(&query, summary));
                    }
                    Query::Search(search) => {
                        if search.collection.is_some() {
                            return Err(Error::new("Collection search requires Chrome"));
                        }
                        return Ok(json!(library.search(&search.query, search.limit.unwrap_or(20))?));
                    }
                    Query::ReadSection(read) => library.section(read.id, read.section)?,
                }
            }
        };
        let content = Markdown {
            href: &|href| href.to_string(),
            linked_anchors: &HashSet::new(),
        }
        .blocks(&section.blocks);
        Ok(Value::String(format!(
            "# {}\n\n{}",
            escape_text(&section.title),
            content
        )))
    }
}
