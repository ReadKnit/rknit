//! The server: exposes every function in `tools` as a Model Context
//! Protocol tool. A tool's doc comment is the description the assistant
//! reads. The doc comments on the tool's input type (in `tools`) describe
//! its parameters.
//!
//! The engine blocks, and its HTTP client must not be used on a thread of
//! the async runtime, so each tool runs its call on a blocking thread. An
//! engine error is returned as the tool's result, marked as an error, with
//! its `cause` and its `code`. The assistant reads the reason and whether
//! a retry may help.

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

/// The server-level instructions sent to the assistant.
const INSTRUCTIONS: &str = "readknit turns web pages into books kept in a library on this machine. \
To make a book of a site, call `discover_toc` with the page that lists its pages, choose one of the \
tables of contents it returns, and call `fetch` with it; to make a book of pages you already know, \
call `fetch` with their addresses. Then `get_document` shows the book's sections, `read_section` \
reads one as Markdown, `search` finds the sections of every book that say given words, and \
`export` writes the book as one file in a Reading (`epub`, `markdown`), Embedding (`jsonl`, \
`chunks`), PKB (`obsidian`, `textpack`, `logseq`, `roam`), or Cloud Doc (`notion`, `html`) format \
(`list_tokenizers` shows tokenizers for `chunks`). A fetch \
goes on past a page or an image that fails: `retry_missing` tries again what the book is then \
`missing`, and `refetch` fetches the whole book again in its place. A tool that fails answers \
with a `cause` and a `code`: `transient` means trying again may help.";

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
        .map_err(|e| ErrorData::internal_error(format!("The answer could not be written as JSON: {}", e), None))?;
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
            .map_err(|e| ErrorData::internal_error(format!("The tool did not finish: {}", e), None))
    }

    /// Runs an engine read. If the request carries a progress token, it
    /// notifies the client of the progress: the number of downloads done out
    /// of the number the read has announced. The read reports from its own
    /// threads into a channel, which is drained to the client before the tool
    /// returns.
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
                // A disconnected client gets no notification. The read continues.
                let _ = context.peer.notify_progress(notification).await;
            }
        });
        let report: Report = Box::new(move |progress| {
            let _ = reports.send((progress.done(), progress.coming()));
        });
        let result = self
            .engine(move |library, downloader| call(library, downloader, report))
            .await;
        // The channel closes when the read drops its tracker.
        let _ = telling.await;
        result
    }
}

#[tool_router]
impl ReadKnit {
    /// Finds the tables of contents of a web page: the lists of pages that a book can be made from.
    /// Pass the URL of the page that lists them (a book's contents page, a documentation page with
    /// its sidebar, or a blog's front page or archive).
    /// Returns the tables of contents found, best first. Each has:
    /// - `source`: how it was found. `navigation` is a cluster of links in the page, `article_list`
    ///   is a list of posts, `feed` is an RSS or Atom feed, and `sitemap_xml` is the site's sitemap.
    /// - `label`: its name.
    /// - `url_count`: the number of pages it lists.
    /// - `urls`: the pages, each with `url`, `title` and its nested pages in `sub_urls`.
    ///
    /// Nothing is stored. Next, call `fetch` with the same `url`, the chosen table's `source` as
    /// `toc`, its `label` as `toc_label`, and the pages to skip in `exclude`.
    /// An empty list means the page lists no pages. Try another page of the site, or pass the pages
    /// themselves to `fetch` in `urls`.
    #[tool(annotations(read_only_hint = true))]
    async fn discover_toc(&self, Parameters(page): Parameters<Page>) -> Answer {
        json(
            self.engine(move |_, downloader| tools::discover_toc(downloader.as_ref(), &page.url))
                .await?,
        )
    }

    /// Fetches web pages into a new book in the library: downloads each page, keeps its readable
    /// part, and downloads its images.
    /// Pass either `urls`, the URLs of the pages themselves in reading order, or `url` with `toc`
    /// (and `toc_label`), a table of contents that `discover_toc` returned for that `url`.
    /// `exclude` skips pages and `details` sets the book's details.
    /// Returns the book:
    /// - `id`: the id that every other tool takes.
    /// - `title`, `author`, `publisher`, `description`, `lang_code` and `section_count`.
    /// - `source`: where its pages came from, stored so the book can be fetched again.
    /// - `missing`: what `retry_missing` retries. This is every requested page that could not be
    ///   read, for any reason (it appears in the book as an empty section), and every image or
    ///   linked-only page that failed for a temporary reason.
    /// - `failed`: every download that failed this time, each with its `url`, `media_type`, `cause`
    ///   and `code`. An image or linked page that is not in `missing` failed permanently and is
    ///   omitted from the book.
    ///
    /// A fetch continues after a page or an image fails. It fails as a whole only when no page
    /// could be read. It can take minutes for a long book.
    /// Next, call `get_document` to see the sections, `read_section` to read one, or `export` to
    /// write the book to a file.
    #[tool(annotations(destructive_hint = false))]
    async fn fetch(&self, Parameters(request): Parameters<Fetch>, context: RequestContext<RoleServer>) -> Answer {
        let fetch = move |library: &str, downloader, report| tools::fetch(library, downloader, request, report);
        json(self.read(context, fetch).await?)
    }

    /// Lists every book in the library, newest first.
    /// Returns for each book its `id`, `title`, `author`, `publisher`, `description`, `lang_code`,
    /// `section_count`, `created_at` (seconds since 1970), `source` (where its pages came from) and
    /// `missing` (what its last fetch could not download).
    /// Next, call `get_document` with an `id` to see a book's sections.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn list_documents(&self) -> Answer {
        json(self.engine(|library, _| tools::list_documents(library)).await?)
    }

    /// Shows one book: the fields `list_documents` returns for it, plus `sections`, its outline.
    /// Each section has its `title`, its `source_url` (the page it was read from), its
    /// `display_order` (its number in the book, starting at 1, in reading order) and its nested
    /// sections in `sections`. The content is not included.
    /// Next, call `read_section` with the book's `id` and a section's `display_order` to read it.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn get_document(&self, Parameters(book): Parameters<Book>) -> Answer {
        json(
            self.engine(move |library, _| tools::get_document(library, book.id))
                .await?,
        )
    }

    /// Reads one section of a book as Markdown text: its title as a heading, then its content. Code,
    /// tables and formulas (as TeX) are preserved, and links and images keep their original targets.
    /// Pass the book's `id` and `section`, the section's `display_order` from `get_document`. A
    /// section's text does not include its nested sections. Read each one by its own number.
    /// A page that could not be fetched is an empty section (see the book's `missing`).
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn read_section(&self, Parameters(request): Parameters<SectionOfBook>) -> Answer {
        text(
            self.engine(move |library, _| tools::read_section(library, request))
                .await?,
        )
    }

    /// Searches the text of every book in the library. Finds the sections that contain every word
    /// of `query`. A word matches any part of a word ("torch" finds "PyTorch"), ignoring case and
    /// accents. Words shorter than three letters are ignored.
    /// Returns at most `limit` sections (20 if omitted), ordered by how close the first match is to
    /// the start of the section. A section whose title contains the words comes before a section
    /// where only the text contains them. Each result has its book's `document_id` and
    /// `document_title`, its `display_order` and `title`, and `excerpt`: the section's text around
    /// the first match, split into parts, each with its `text` and whether it is `matched`. An empty
    /// list means no section contains every word.
    /// Next, call `read_section` with a result's `document_id` as `id` and its `display_order` as
    /// `section` to read the whole section.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn search(&self, Parameters(request): Parameters<Search>) -> Answer {
        json(self.engine(move |library, _| tools::search(library, request)).await?)
    }

    /// Changes a book's details: its `title`, `author`, `publisher`, `description` and
    /// `lang_code`.
    /// Pass the book's `id` and only the details to change. The other details are unchanged, and
    /// the content does not change.
    /// Returns the updated book, in the form `list_documents` returns.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn update_details(&self, Parameters(request): Parameters<UpdateDetails>) -> Answer {
        json(
            self.engine(move |library, _| tools::update_details(library, request))
                .await?,
        )
    }

    /// Deletes a book from the library, with its sections and its images. This cannot be undone.
    /// Files that were already exported are not deleted.
    /// Pass the book's `id`. Returns the book as it was before deletion.
    #[tool(annotations(destructive_hint = true, open_world_hint = false))]
    async fn delete_document(&self, Parameters(book): Parameters<Book>) -> Answer {
        json(
            self.engine(move |library, _| tools::delete_document(library, book.id))
                .await?,
        )
    }

    /// Lists the supported embedding tokenizer presets for `chunks` export, the models each one
    /// matches, its download size, and whether it is already cached on disk.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn list_tokenizers(&self) -> Answer {
        json(self.engine(|library, _| Ok(tools::list_tokenizers(library))).await?)
    }

    /// Writes a book to disk as one file in a Reading (`epub`, `markdown`), Embedding (`jsonl`,
    /// `chunks`), PKB (`obsidian`, `textpack`, `logseq`, `roam`), or Cloud Doc (`notion`, `html`)
    /// format. `markdown`, `obsidian`, and `logseq` produce many files, zipped in a folder named
    /// after the book. Pass the book's `id`, the `format`, and `path` (an absolute file path).
    /// For `epub`, `cover_image` and `css` are optional. For `chunks`, `tokenizer` (`heuristic`, preset id from
    /// `list_tokenizers`, HuggingFace `org/model` slug, or local `.tiktoken` / `tokenizer.json`),
    /// `max_tokens`, `overlap_tokens`, `prepend_heading_path`, and `include_image_alt` are
    /// optional. Returns `paths`: the file written.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn export(&self, Parameters(request): Parameters<Export>) -> Answer {
        json(
            self.engine(move |library, downloader| tools::export(library, downloader.as_ref(), request))
                .await?,
        )
    }

    /// Retries the pages and images that a book lists in `missing`: the requested pages that its
    /// last fetch could not read, and the images and linked pages that failed for a temporary reason
    /// (a timeout, a server error, or a server asking to slow down).
    /// Pass the book's `id`. Each item that downloads is placed where it belongs in the book. The
    /// rest of the book is not fetched again.
    /// Returns what is still missing, each with its `address`, `kind` (`page` or `image`) and
    /// `reason`. An empty list means the book is complete. Call it again later for what remains.
    #[tool(annotations(destructive_hint = false))]
    async fn retry_missing(&self, Parameters(book): Parameters<Book>, context: RequestContext<RoleServer>) -> Answer {
        let retry = move |library: &str, downloader, report| tools::retry_missing(library, downloader, book.id, report);
        json(self.read(context, retry).await?)
    }

    /// Fetches a book again from the start and replaces it in place. Its pages are found again from
    /// the same origin: the same links, or the same table of contents in its current state, with new
    /// pages included and the excluded pages skipped. Its sections and images are replaced.
    /// Pass the book's `id`. Its `id` and its details (title, author and the rest) are kept.
    /// Returns the book as `fetch` does, with `missing` and `failed`. It fails, and the book is left
    /// unchanged, when no page could be read or when the book has no record of where its pages came
    /// from.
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
