//! MCP tool router exposing the functions in `tools`. Doc comments on each tool
//! method become the tool descriptions sent to assistants, and doc comments on
//! the input structs in `tools` become the JSON Schema parameter descriptions.
//!
//! Because the engine performs blocking I/O and HTTP requests, each tool runs
//! on a blocking thread. Engine errors are returned as structured MCP tool
//! errors containing `cause` and `code`.

use crate::mcp::tools::Report;
use crate::mcp::tools::{self, Book, Export, Fetch, Page, Search, SectionOfBook, UpdateDetails};
use rknit_core::contract;
use rknit_core::web::Downloader;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, ProgressNotificationParam, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{tool, tool_handler, tool_router, ErrorData, RoleServer, ServerHandler};
use serde::Serialize;
use std::sync::Arc;

/// Server-level instructions sent to the MCP client during initialization.
const INSTRUCTIONS: &str = "ReadKnit turns web pages into books stored in a local library. \
To capture a multi-page site, call `discover_toc` on its table-of-contents or index page, pick one \
of the returned candidates, and pass it to `fetch`; if you already know the exact page URLs, pass \
them directly to `fetch`. Use `get_document` to inspect a book's outline, `read_section` to read a \
section as Markdown, and `search` to find matching sections across all books. Use `export` to write \
a book to disk in a Reading (`epub`, `markdown`), Embedding (`jsonl`, `chunks`), PKB (`obsidian`, \
`textpack`, `logseq`, `roam`), or Cloud Doc (`notion`, `html`) format, and `list_tokenizers` to \
inspect available tokenizers for `chunks`. Fetches continue past individual page or image failures: \
call `retry_missing` to retry failed items listed in `missing`, or `refetch` to rebuild the entire \
book from its source. Tool errors return `{cause, code}`; `code: \"transient\"` indicates that \
retrying may succeed.";

/// The tools, bound to one library file and one downloader.
pub struct ReadKnit {
    library: Arc<str>,
    downloader: Arc<dyn Downloader>,
    tool_router: ToolRouter<ReadKnit>,
}

type Answer = Result<CallToolResult, ErrorData>;

/// Converts an engine error into a tool result.
fn failure(error: contract::Error) -> CallToolResult {
    CallToolResult::structured_error(serde_json::json!({ "cause": error.cause, "code": error.code }))
}

/// Converts the result of an engine call into a tool result: the engine's
/// type serialized as JSON.
fn json<T: Serialize>(result: contract::Result<T>) -> Answer {
    let value = match result {
        Ok(value) => value,
        Err(error) => return Ok(failure(error)),
    };
    let value = serde_json::to_value(value)
        .map_err(|e| ErrorData::internal_error(format!("Failed to serialize tool output as JSON: {}", e), None))?;
    Ok(CallToolResult::structured(value))
}

/// Converts text returned by an engine call into a tool result.
fn text(result: contract::Result<String>) -> Answer {
    Ok(match result {
        Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
        Err(error) => failure(error),
    })
}

impl ReadKnit {
    pub fn new(library: String, downloader: Arc<dyn Downloader>) -> ReadKnit {
        ReadKnit {
            library: library.into(),
            downloader,
            tool_router: ReadKnit::tool_router(),
        }
    }

    /// Runs an engine call on a blocking thread, passing it the library file
    /// and the downloader.
    async fn engine<T: Send + 'static>(
        &self,
        call: impl FnOnce(&str, Arc<dyn Downloader>) -> contract::Result<T> + Send + 'static,
    ) -> Result<contract::Result<T>, ErrorData> {
        let (library, downloader) = (self.library.clone(), self.downloader.clone());
        tokio::task::spawn_blocking(move || call(&library, downloader))
            .await
            .map_err(|e| ErrorData::internal_error(format!("Tool task failed: {}", e), None))
    }

    /// Runs a blocking engine fetch, forwarding download progress notifications
    /// to the MCP client whenever the request includes a progress token.
    /// Progress updates are sent from download threads over an unbounded
    /// channel and drained before the tool returns.
    async fn read<T: Send + 'static>(
        &self,
        context: RequestContext<RoleServer>,
        call: impl FnOnce(&str, Arc<dyn Downloader>, Report) -> contract::Result<T> + Send + 'static,
    ) -> Result<contract::Result<T>, ErrorData> {
        let Some(token) = context.meta.get_progress_token() else {
            return self
                .engine(move |library, downloader| call(library, downloader, Box::new(|_| {})))
                .await;
        };
        let (reports, mut reported) = tokio::sync::mpsc::unbounded_channel::<(u32, u32)>();
        let telling = tokio::spawn(async move {
            while let Some((done, coming)) = reported.recv().await {
                let notification = ProgressNotificationParam::new(token.clone(), done as f64).with_total(coming as f64);
                // Ignore notification errors if the client disconnected; the fetch continues.
                let _ = context.peer.notify_progress(notification).await;
            }
        });
        let report: Report = Box::new(move |progress| {
            let _ = reports.send((progress.done(), progress.coming()));
        });
        let result = self
            .engine(move |library, downloader| call(library, downloader, report))
            .await;
        // The channel closes once the fetch drops its progress tracker.
        let _ = telling.await;
        result
    }
}

#[tool_router]
impl ReadKnit {
    /// Discover candidate tables of contents on a web page (for example, a book's index page, a
    /// documentation page with a sidebar, or a blog archive).
    ///
    /// Returns candidates ranked best first. Each candidate contains:
    /// - `source`: discovery method (`navigation`, `article_list`, `feed`, or `sitemap_xml`).
    /// - `label`: human-readable label for the candidate.
    /// - `url_count`: total number of listed pages.
    /// - `urls`: nested page entries, each with `url`, `title`, and `sub_urls`.
    ///
    /// This tool does not store anything. Next, call `fetch` with the same `url`, the chosen
    /// candidate's `source` as `toc`, its `label` as `toc_label`, and any URLs to skip in
    /// `exclude`. An empty list means no table of contents was found; try another page on the site
    /// or pass explicit page URLs to `fetch` via `urls`.
    #[tool(annotations(read_only_hint = true))]
    async fn discover_toc(&self, Parameters(page): Parameters<Page>) -> Answer {
        json(
            self.engine(move |_, downloader| tools::discover_toc(downloader.as_ref(), &page.url))
                .await?,
        )
    }

    /// Fetch web pages into a new book in the library, extracting readable content and downloading
    /// images.
    ///
    /// Provide either `urls` (explicit page URLs in reading order) or `url` together with `toc`
    /// (and optionally `toc_label`) from `discover_toc`. Use `exclude` to skip specific URLs and
    /// `details` to override the book's metadata.
    ///
    /// Returns the created book summary:
    /// - `id`: book ID accepted by the other book tools.
    /// - `title`, `author`, `publisher`, `description`, `lang_code`, `section_count`, and
    ///   `created_at` (Unix timestamp in seconds).
    /// - `source`: origin record used for future `refetch` calls.
    /// - `missing`: items eligible for `retry_missing`—any requested page that failed (kept as an
    ///   empty placeholder section) plus any image or linked page that failed transiently.
    /// - `reserved`: sites that declared AI or text-and-data-mining reservations in `robots.txt`
    ///   or `tdmrep.json`.
    /// - `failed`: every download failure from this fetch (`url`, `media_type`, `cause`, `code`).
    ///   Permanently failed linked pages are omitted; permanently failed images remain as remote
    ///   URLs rather than stored assets.
    ///
    /// Fetching continues past individual download errors and fails as a whole only if no page
    /// could be read. Large books may take several minutes. Next, call `get_document`,
    /// `read_section`, or `export`.
    #[tool(annotations(destructive_hint = false))]
    async fn fetch(&self, Parameters(request): Parameters<Fetch>, context: RequestContext<RoleServer>) -> Answer {
        let fetch = move |library: &str, downloader, report| tools::fetch(library, downloader, request, report);
        json(self.read(context, fetch).await?)
    }

    /// List all books in the library, newest first.
    ///
    /// Returns each book's `id`, `title`, `author`, `publisher`, `description`, `lang_code`,
    /// `section_count`, `created_at` (Unix timestamp in seconds), `source`, `missing` items from
    /// the last fetch, and `reserved` sites that declared AI or data-mining reservations.
    /// Next, call `get_document` with a book's `id` to inspect its outline.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn list_documents(&self) -> Answer {
        json(self.engine(|library, _| tools::list_documents(library)).await?)
    }

    /// Return a book's metadata (the same fields as `list_documents`) together with its nested
    /// `sections` outline. Each section includes `title`, `source_url`, `display_order` (1-based
    /// index in reading order), and nested `sections`. Section content is omitted; call
    /// `read_section` with the book's `id` and a section's `display_order` to read it.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn get_document(&self, Parameters(book): Parameters<Book>) -> Answer {
        json(
            self.engine(move |library, _| tools::get_document(library, book.id))
                .await?,
        )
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
        text(
            self.engine(move |library, _| tools::read_section(library, request))
                .await?,
        )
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
        json(self.engine(move |library, _| tools::search(library, request)).await?)
    }

    /// Update a book's metadata (`title`, `author`, `publisher`, `description`, or `lang_code`).
    /// Pass the book's `id` and only the fields to change; omitted fields and book content remain
    /// unchanged. Returns the updated book summary in the same format as `list_documents`.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn update_details(&self, Parameters(request): Parameters<UpdateDetails>) -> Answer {
        json(
            self.engine(move |library, _| tools::update_details(library, request))
                .await?,
        )
    }

    /// Permanently delete a book, along with its sections and stored images, from the library.
    /// Previously exported files on disk are not affected. Pass the book's `id`; returns the
    /// deleted book's summary as it existed prior to removal.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn delete_document(&self, Parameters(book): Parameters<Book>) -> Answer {
        json(
            self.engine(move |library, _| tools::delete_document(library, book.id))
                .await?,
        )
    }

    /// List the supported embedding tokenizer presets for `chunks` export, including the models
    /// each preset covers, its download size in bytes, and whether it is already cached on disk.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn list_tokenizers(&self) -> Answer {
        json(self.engine(|library, _| Ok(tools::list_tokenizers(library))).await?)
    }

    /// Export a book to a single output file on disk in a Reading (`epub`, `markdown`), Embedding
    /// (`jsonl`, `chunks`), PKB (`obsidian`, `textpack`, `logseq`, `roam`), or Cloud Doc (`notion`,
    /// `html`) format. Multi-file formats (`markdown`, `obsidian`, `logseq`) are packaged into a
    /// `.zip` archive containing a folder named after the book.
    ///
    /// Pass the book's `id`, `format`, and an absolute output `path`. Optional parameters:
    /// `cover_image` and `css` for `epub`; `tokenizer` (preset ID from `list_tokenizers`, Hugging
    /// Face `org/model` slug, direct URL, or local `.tiktoken` / `tokenizer.json` path),
    /// `max_tokens`, `overlap_tokens`, `prepend_heading_path`, and `include_image_alt` for
    /// `chunks`. Returns `paths` listing the written file.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn export(&self, Parameters(request): Parameters<Export>) -> Answer {
        json(
            self.engine(move |library, downloader| tools::export(library, downloader.as_ref(), request))
                .await?,
        )
    }

    /// Retry downloading the missing pages and images recorded on a book: requested pages that
    /// previously failed, plus images and linked pages that failed transiently (timeouts, server
    /// errors, or rate limits). Only missing items are fetched; downloaded items are stored in
    /// place without touching the rest of the book.
    ///
    /// Pass the book's `id`. Returns the items still missing (`address`, `kind`, `reason`); an
    /// empty list means the book is complete.
    #[tool(annotations(destructive_hint = false))]
    async fn retry_missing(&self, Parameters(book): Parameters<Book>, context: RequestContext<RoleServer>) -> Answer {
        let retry = move |library: &str, downloader, report| tools::retry_missing(library, downloader, book.id, report);
        json(self.read(context, retry).await?)
    }

    /// Re-fetch a book from its original source and replace its sections and images in place while
    /// preserving its `id` and metadata. Pages are re-discovered from the stored origin (keeping
    /// exclusions and picking up newly added pages).
    ///
    /// Pass the book's `id`. Returns the updated book summary with `missing` and `failed` lists.
    /// Fails without modifying the book if no page can be read or if the book has no recorded
    /// source origin.
    #[tool(annotations(destructive_hint = true))]
    async fn refetch(&self, Parameters(book): Parameters<Book>, context: RequestContext<RoleServer>) -> Answer {
        let refetch = move |library: &str, downloader, report| tools::refetch(library, downloader, book.id, report);
        json(self.read(context, refetch).await?)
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
