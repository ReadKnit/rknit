use super::tools::{Book, ListDocuments, Query, Search, SectionOfBook, Source};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{tool, tool_handler, tool_router, ErrorData, ServerHandler};

const INSTRUCTIONS: &str =
    "Use list_documents to find book IDs, get_document for outlines, search for matches and read_section for Markdown.";

pub struct ReadKnit {
    source: Source,
    tool_router: ToolRouter<ReadKnit>,
}

type Answer = Result<CallToolResult, ErrorData>;

impl ReadKnit {
    pub fn new(source: Source) -> Self {
        let mut tool_router = Self::tool_router();
        if matches!(source, Source::File(_)) {
            tool_router.remove_route("list_collections");
        }
        Self { source, tool_router }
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
        description = "List named Chrome collections with shared books. Each has a name and document_ids for get_document.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_collections(&self) -> Answer {
        self.query(Query::ListCollections).await
    }

    #[tool(
        description = "List shared books newest first with id, title, section_count and author when available.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn list_documents(&self, Parameters(filter): Parameters<ListDocuments>) -> Answer {
        self.query(Query::ListDocuments(filter)).await
    }

    #[tool(
        description = "Return a book's metadata, any missing pages and site reservations, and its nested\n\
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
        description = "Search shared books for sections containing every word in `query`, optionally within one Chrome collection.\n\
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
