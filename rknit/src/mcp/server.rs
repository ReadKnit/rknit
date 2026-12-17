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
    #[tool(
        description = "List all books in the library, newest first.\n\
        Returns each book's `id`, `title`, `author`, `publisher`, `description`, `lang_code`,\n\
        `section_count`, `created_at` (Unix timestamp in seconds), `source`, `missing` items from\n\
        the last fetch, and `reserved` sites that declared AI or data-mining reservations.\n\
        Next, call `get_document` with a book's `id` to inspect its outline.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_documents(&self) -> Answer {
        self.query(Query::ListDocuments).await
    }

    #[tool(
        description = "Return a book's metadata (the same fields as `list_documents`) together with its nested\n\
        `sections` outline. Each section includes `title`, `source_url`, `display_order` (1-based\n\
        index in reading order), and nested `sections`. Section content is omitted; call\n\
        `read_section` with the book's `id` and a section's `display_order` to read it.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn get_document(&self, Parameters(book): Parameters<Book>) -> Answer {
        self.query(Query::GetDocument(book)).await
    }

    #[tool(
        description = "Read a single section of a book as Markdown, headed by its title. Code blocks, tables, and\n\
        formulas (as TeX when available) are preserved; links keep their original URLs, downloaded\n\
        images reference their stored asset paths, and undownloaded images keep their remote URLs.\n\
        Pass the book's `id` and the section's 1-based `display_order` from `get_document`. Nested\n\
        subsections are not included—read each subsection by its own `display_order`. A page that\n\
        could not be fetched appears as an empty section (see `missing`).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn read_section(&self, Parameters(request): Parameters<SectionOfBook>) -> Answer {
        self.query(Query::ReadSection(request)).await
    }

    #[tool(
        description = "Search across all books in the library for sections containing every word in `query`.\n\
        Matching is case- and accent-insensitive substring search (\"torch\" matches \"PyTorch\");\n\
        words shorter than three characters are ignored.\n\
        Returns up to `limit` hits (default 20), prioritizing title matches over body-only matches\n\
        and ordering by earliest match position. Each hit includes `document_id`, `document_title`,\n\
        `display_order`, `title`, and `excerpt` (segments with `text` and `matched` flags). Call\n\
        `read_section` with `document_id` and `display_order` to read a matching section in full.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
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
