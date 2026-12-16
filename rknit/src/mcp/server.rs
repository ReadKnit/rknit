use super::tools::{Book, Query, Search, SectionOfBook, Source};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{tool, tool_handler, tool_router, ErrorData, ServerHandler};

const INSTRUCTIONS: &str = "Read books without modifying them. Use list_documents to find book IDs, get_document for outlines, search for matches and read_section for Markdown.";

pub struct ReadKnit {
    source: Source,
    tool_router: ToolRouter<ReadKnit>,
}

type Answer = Result<CallToolResult, ErrorData>;

impl ReadKnit {
    pub fn new(source: Source) -> Self {
        Self {
            source,
            tool_router: Self::tool_router(),
        }
    }

    async fn query(&self, query: Query) -> Answer {
        let source = self.source.clone();
        let result = tokio::task::spawn_blocking(move || source.read(query))
            .await
            .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(match result {
            Ok(serde_json::Value::String(text)) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Ok(value) => CallToolResult::structured(value),
            Err(error) => {
                CallToolResult::structured_error(serde_json::json!({ "cause": error.cause, "code": error.code }))
            }
        })
    }
}

#[tool_router]
impl ReadKnit {
    /// List all books in the library, newest first.
    ///
    /// Returns each book's `id`, `title`, `author`, `publisher`, `description`, `lang_code`,
    /// `section_count`, `created_at` (Unix timestamp in seconds), `source`, `missing` items from
    /// the last fetch, and `reserved` sites that declared AI or data-mining reservations.
    /// Next, call `get_document` with a book's `id` to inspect its outline.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn list_documents(&self) -> Answer {
        self.query(Query::ListDocuments).await
    }

    /// Return a book's metadata (the same fields as `list_documents`) together with its nested
    /// `sections` outline. Each section includes `title`, `source_url`, `display_order` (1-based
    /// index in reading order), and nested `sections`. Section content is omitted; call
    /// `read_section` with the book's `id` and a section's `display_order` to read it.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn get_document(&self, Parameters(book): Parameters<Book>) -> Answer {
        self.query(Query::GetDocument(book)).await
    }

    /// Read a single section of a book as Markdown, headed by its title. Code blocks, tables, and
    /// formulas (as TeX when available) are preserved; links keep their original URLs, downloaded
    /// images reference their stored asset paths, and undownloaded images keep their remote URLs.
    ///
    /// Pass the book's `id` and the section's 1-based `display_order` from `get_document`. Nested
    /// subsections are not included—read each subsection by its own `display_order`. A page that
    /// could not be fetched appears as an empty section (see `missing`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn read_section(&self, Parameters(request): Parameters<SectionOfBook>) -> Answer {
        self.query(Query::ReadSection(request)).await
    }

    /// Search across all books in the library for sections containing every word in `query`.
    /// Matching is case- and accent-insensitive substring search ("torch" matches "PyTorch");
    /// words shorter than three characters are ignored.
    ///
    /// Returns up to `limit` hits (default 20), prioritizing title matches over body-only matches
    /// and ordering by earliest match position. Each hit includes `document_id`, `document_title`,
    /// `display_order`, `title`, and `excerpt` (segments with `text` and `matched` flags). Call
    /// `read_section` with `document_id` and `display_order` to read a matching section in full.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn search(&self, Parameters(request): Parameters<Search>) -> Answer {
        self.query(Query::Search(request)).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for ReadKnit {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("readknit", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}
