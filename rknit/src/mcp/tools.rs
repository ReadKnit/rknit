//! The implementation of each tool: a blocking function over the library
//! file and the downloader, built from the core's calls. Each call opens the
//! library and closes it when it returns. A tool's input is a type in this
//! file, and the assistant reads the type's field comments as the tool's
//! input schema. A tool's output is one of the engine's types.

use rknit_core::contract::{Disk, Error, Failure, Following, Output, Progress, ProgressTracker, Rendering, Result};
use rknit_core::ir::{Details, Missing};
use rknit_core::web::toc_discovery::{self, TocCandidate};
use rknit_core::web::{Downloader, Origin, UrlDesc, WebSource};
use rknit_core::{DocumentSummary, FetchInto, Library, OutlineSection, SearchHit};
use rknit_plugins::chunks::{
    load_spec_uncached, tokenizer_presets, ChunkConfig, HeuristicTokenizer, Tokenizer, TokenizerCache, TokenizerPreset,
};
use rknit_plugins::epub::cover_from_file;
use rknit_plugins::markdown::{escape_text, Markdown};
use rknit_plugins::{plugin_named, plugins, Settings};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;

/// The page that `discover_toc` searches.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct Page {
    /// The URL of the page that lists the wanted pages: a book's contents
    /// page, a documentation page with its sidebar, or a blog's front page or
    /// archive.
    pub url: String,
}

/// A book in the library.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct Book {
    /// The book's id, as returned by `fetch` and `list_documents`.
    pub id: i64,
}

/// The details given for a book. A detail that is omitted is not set.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GivenDetails {
    /// The book's title.
    pub title: Option<String>,
    /// The book's author.
    pub author: Option<String>,
    /// The book's publisher. For web pages, this is the site.
    pub publisher: Option<String>,
    /// A few sentences describing what the book is about.
    pub description: Option<String>,
    /// The language code of the book's text, such as "en", "nl" or "it".
    pub lang_code: Option<String>,
}

impl GivenDetails {
    /// Returns `kept` with each given detail replacing its value.
    fn over(self, kept: Details) -> Details {
        Details {
            title: self.title.unwrap_or(kept.title),
            author: self.author.unwrap_or(kept.author),
            publisher: self.publisher.unwrap_or(kept.publisher),
            description: self.description.unwrap_or(kept.description),
            lang_code: self.lang_code.unwrap_or(kept.lang_code),
        }
    }
}

/// The pages to fetch into a new book: either the pages themselves (`urls`)
/// or a table of contents of a page (`url` with `toc`).
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct Fetch {
    /// The URLs of the pages themselves, in reading order. Each page becomes
    /// a chapter. Give either this, or `url` with `toc`.
    pub urls: Option<Vec<String>>,
    /// The URL of the page where a table of contents was found: the `url`
    /// that was passed to `discover_toc`. Give it together with `toc`.
    pub url: Option<String>,
    /// The table of contents of `url` that lists the pages: the `source` of
    /// one that `discover_toc` returned (`navigation`, `article_list`, `feed`
    /// or `sitemap_xml`).
    pub toc: Option<String>,
    /// The `label` of that table of contents. It distinguishes the table from
    /// another one with the same `source`. If omitted, the first table with
    /// that `source` is used.
    pub toc_label: Option<String>,
    /// URLs to exclude from the book, written exactly as they appear in the
    /// table of contents. Excluding a page does not exclude the pages nested
    /// under it. List those too to exclude them.
    pub exclude: Option<Vec<String>>,
    /// Also fetch the same-site pages that the book's pages link to, into an
    /// appendix. If omitted, only the listed pages are fetched.
    pub follow_internal_links: Option<bool>,
    /// The book's details. Any detail that is omitted comes from the first
    /// page: its title, description, language and author, and its site as
    /// the publisher.
    pub details: Option<GivenDetails>,
}

impl Fetch {
    /// Returns the origin of the book's pages, as the book stores it, so that
    /// any client can fetch the book again.
    fn origin(&self) -> Result<Origin> {
        let origin = Origin {
            excluded: self.exclude.clone().unwrap_or_default(),
            follow_internal_links: self.follow_internal_links.unwrap_or(false),
            ..Default::default()
        };
        match (self.urls.as_deref(), &self.url, &self.toc) {
            (Some([first, ..]), None, None) => Ok(Origin {
                address: first.clone(),
                toc: "links".to_string(),
                toc_label: "Links given by the assistant".to_string(),
                links: self.urls.as_ref().map(|urls| {
                    urls.iter().map(|url| UrlDesc { url: url.clone(), ..Default::default() }).collect()
                }),
                ..origin
            }),
            (None, Some(url), Some(toc)) => Ok(Origin {
                address: url.clone(),
                toc: toc.clone(),
                toc_label: self.toc_label.clone().unwrap_or_default(),
                ..origin
            }),
            _ => Err(Error::new(
                "Give either `urls`, the pages themselves, or `url` with `toc`, a table of contents that `discover_toc` returned",
            )),
        }
    }
}

/// A book after a read: its current state in the library, and every
/// download that failed during the read.
#[derive(Debug, Serialize)]
pub struct Fetched {
    #[serde(flatten)]
    pub document: DocumentSummary,
    pub failed: Vec<Failure>,
}

/// A book with its section outline.
#[derive(Debug, Serialize)]
pub struct Outlined {
    #[serde(flatten)]
    pub document: DocumentSummary,
    pub sections: Vec<OutlineSection>,
}

/// One section of a book.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SectionOfBook {
    /// The book's id.
    pub id: i64,
    /// The section's number: its `display_order` in the outline that
    /// `get_document` returns, starting at 1.
    pub section: u16,
}

/// A search of the library.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct Search {
    /// The words to search for, separated by spaces. A section matches when
    /// it contains every word. A word matches any part of a word ("torch"
    /// finds "PyTorch"), ignoring case and accents. Words shorter than three
    /// letters are ignored.
    pub query: String,
    /// The maximum number of sections to return. Defaults to 20.
    pub limit: Option<u32>,
}

/// The changes to a book's details.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateDetails {
    /// The book's id.
    pub id: i64,
    #[serde(flatten)]
    pub details: GivenDetails,
}

/// The file formats a book can be exported in: the ids of the plugins built
/// into the server.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// One `.epub` file, for a reading app or an e-reader.
    Epub,
    /// A `.zip` of a folder that contains `README.md` with the table of
    /// contents, one file per section, and the images.
    Markdown,
    /// One `.jsonl` file with one line per section, containing its text and
    /// its HTML.
    Jsonl,
    /// One `.jsonl` file of structure-preserving embedding chunks, sized by
    /// a tokenizer.
    Chunks,
    /// A `.zip` of an Obsidian / Foam vault with YAML frontmatter, `_Index.md`,
    /// `[[Wikilinks#Heading]]`, and `![[Images/...]]`.
    Obsidian,
    /// One TextBundle v2 `.textpack` archive for Bear, Ulysses, and Craft.
    Textpack,
    /// A `.zip` of Logseq outliner pages (`pages/*.md` and `assets/Images/*`).
    Logseq,
    /// One Roam Research import-ready graph `.roam.json` file.
    Roam,
    /// One Notion Markdown & CSV `.notion.zip` archive with nested subpage
    /// folders and `Chapters.csv`.
    Notion,
    /// One self-contained `.html` file with base64 images for Google Docs
    /// and Confluence.
    Html,
}

impl Format {
    /// Returns the id of the plugin that writes the format: the format's name
    /// as a request spells it.
    fn id(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|id| id.as_str().map(String::from))
            .unwrap_or_default()
    }
}

/// A supported tokenizer preset and whether it is cached beside the library.
#[derive(Debug, Serialize)]
pub struct ListedTokenizer {
    #[serde(flatten)]
    pub preset: TokenizerPreset,
    pub cached: bool,
}

/// A book to export to a file.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct Export {
    /// The book's id.
    pub id: i64,
    pub format: Format,
    /// The absolute path of the output file (`~` is not expanded): `.epub`,
    /// `.jsonl`, `.textpack`, `.roam.json`, `.notion.zip`, `.html`, or `.zip`
    /// for `markdown`, `obsidian`, and `logseq`. Missing parent folders are
    /// created. An existing file is replaced.
    pub path: String,
    /// For `epub`: the path of a PNG, JPEG or SVG file to use
    /// as the cover. If omitted, the book has no cover image.
    pub cover_image: Option<String>,
    /// For `epub`: custom CSS for the book, applied on top of the
    /// default stylesheet that every book uses.
    pub css: Option<String>,
    /// For `chunks`: preset id (`heuristic`, `cl100k_base`,
    /// `o200k_base`, `voyage-3`, `bge-small-en-v1.5`, `bge-m3`,
    /// `nomic-embed-text-v1.5`, `qwen3-embedding`), HuggingFace `org/model`
    /// repo, or path to a `.tiktoken` / `tokenizer.json` file. Defaults to
    /// `heuristic`.
    pub tokenizer: Option<String>,
    /// For `chunks`: maximum tokens per chunk (default 512).
    pub max_tokens: Option<usize>,
    /// For `chunks`: trailing token overlap within a section (default 64).
    pub overlap_tokens: Option<usize>,
    /// For `chunks`: prepend `Book > Section > Heading` context line
    /// (default true).
    pub prepend_heading_path: Option<bool>,
    /// For `chunks`: include image `alt` descriptions in chunk `text`
    /// (default true).
    pub include_image_alt: Option<bool>,
}

/// Returns the tables of contents found for the page at `url`, best first.
pub fn discover_toc(downloader: &dyn Downloader, url: &str) -> Result<Vec<TocCandidate>> {
    let page = downloader.download_url_content_as_string(url)?;
    Ok(toc_discovery::discover_toc(&page, url, downloader))
}

/// A callback that receives a read's progress each time a download finishes.
/// The read calls it from its download threads, one call at a time and in
/// order.
pub type Report = Box<dyn Fn(&Progress) + Send + Sync>;

/// Tracks a read for a tool. `report` receives the progress, and the read
/// continues after each failure. Returns the same tracker twice: once to
/// query the failures after the read ends, and once as the type the engine
/// accepts.
fn following(report: Report) -> (Arc<Following>, Arc<dyn ProgressTracker>) {
    let following = Arc::new(Following::new(false, move |progress, _| report(progress)));
    (following.clone(), following)
}

/// Returns document `id` as stored in the library after `following`'s read
/// has ended.
fn fetched(library: &Library, id: i64, following: &Following) -> Result<Fetched> {
    Ok(Fetched {
        document: library.summary(id)?,
        failed: following.progress().failures,
    })
}

/// Fetches the pages that `request` names into a new book.
pub fn fetch(library: &str, downloader: Arc<dyn Downloader>, request: Fetch, report: Report) -> Result<Fetched> {
    let origin = request.origin()?;
    let details = request.details.unwrap_or_default().over(Details::default());
    let source = origin.source(downloader)?;
    let (following, progress) = following(report);
    let mut library = Library::open(library)?;
    let id = library.fetch(&source, FetchInto::NewDocument(&details), &origin.json(), &progress)?;
    fetched(&library, id, &following)
}

/// Returns every book in the library, newest first.
pub fn list_documents(library: &str) -> Result<Vec<DocumentSummary>> {
    Library::open(library)?.documents()
}

/// Returns book `id` with its outline.
pub fn get_document(library: &str, id: i64) -> Result<Outlined> {
    let library = Library::open(library)?;
    Ok(Outlined {
        document: library.summary(id)?,
        sections: library.outline(id)?.sections,
    })
}

/// Returns one section of a book as Markdown, under its title. Its links
/// and images keep the targets they had in the page.
pub fn read_section(library: &str, request: SectionOfBook) -> Result<String> {
    let section = Library::open(library)?.section(request.id, request.section)?;
    let content = Markdown {
        href: &|href| href.to_string(),
        linked_anchors: &HashSet::new(),
    }
    .blocks(&section.blocks);
    Ok(format!("# {}\n\n{}", escape_text(&section.title), content))
}

/// Returns the sections of every book that contain each word of
/// `request.query`, best first.
pub fn search(library: &str, request: Search) -> Result<Vec<SearchHit>> {
    Library::open(library)?.search(&request.query, request.limit.unwrap_or(20))
}

/// Changes only the given details of a book, and returns the updated book.
pub fn update_details(library: &str, request: UpdateDetails) -> Result<DocumentSummary> {
    let mut library = Library::open(library)?;
    let details = request.details.over(library.summary(request.id)?.details);
    library.update_details(request.id, &details)?;
    library.summary(request.id)
}

/// Removes a book, and returns the book as it was before removal.
pub fn delete_document(library: &str, id: i64) -> Result<DocumentSummary> {
    let mut library = Library::open(library)?;
    let document = library.summary(id)?;
    library.delete_document(id)?;
    Ok(document)
}

/// Lists supported tokenizer presets and which ones are already cached.
pub fn list_tokenizers(library: &str) -> Vec<ListedTokenizer> {
    let cached = TokenizerCache::beside_library(library)
        .map(|cache| cache.cached_preset_ids())
        .unwrap_or_else(|| ["heuristic".to_string()].into_iter().collect());
    tokenizer_presets()
        .into_iter()
        .map(|preset| {
            let is_cached = cached.contains(&preset.id);
            ListedTokenizer {
                preset,
                cached: is_cached,
            }
        })
        .collect()
}

fn chunk_config_of(request: &Export) -> ChunkConfig {
    let defaults = ChunkConfig::default();
    let max_tokens = request.max_tokens.unwrap_or(defaults.max_tokens);
    let overlap_tokens = request
        .overlap_tokens
        .unwrap_or_else(|| defaults.overlap_tokens.min(max_tokens.saturating_sub(1)));
    ChunkConfig {
        max_tokens,
        overlap_tokens,
        prepend_heading_path: request.prepend_heading_path.unwrap_or(defaults.prepend_heading_path),
        include_image_alt: request.include_image_alt.unwrap_or(defaults.include_image_alt),
    }
}

fn load_mcp_tokenizer(
    spec_opt: Option<&str>,
    library_path: &str,
    downloader: &dyn Downloader,
) -> Result<Box<dyn Tokenizer>> {
    let spec = spec_opt.unwrap_or("heuristic");
    match TokenizerCache::beside_library(library_path) {
        Some(cache) => Ok(cache
            .load_or_download(spec, |url| downloader.download_url_content(url))?
            .0),
        None => load_spec_uncached(spec, |url| downloader.download_url_content(url)),
    }
}

/// Writes a book to `request.path` in `request.format`, using that format's
/// plugin from the plugins built into the server.
pub fn export(library_path: &str, downloader: &dyn Downloader, request: Export) -> Result<Rendering> {
    let library = Library::open(library_path)?;
    // The request's settings passed to the plugins: the EPUB's CSS and cover,
    // the chunk sizes, and the tokenizer, which is loaded only for chunks.
    let tokenizer: Box<dyn Tokenizer> = match request.format {
        Format::Chunks => load_mcp_tokenizer(request.tokenizer.as_deref(), library_path, downloader)?,
        _ => Box::new(HeuristicTokenizer),
    };
    let cover = match request.format {
        Format::Epub => request.cover_image.as_deref().map(cover_from_file).transpose()?,
        _ => None,
    };
    let plugins = plugins(Settings {
        chunks: chunk_config_of(&request),
        css: request.css.unwrap_or_default(),
        cover,
        tokenizer: tokenizer.as_ref(),
    });
    let format = request.format.id();
    let plugin = plugin_named(&plugins, &format).ok_or_else(|| Error::new(format!("No plugin writes {}", format)))?;

    let exported = rknit_core::export(&library.document(request.id)?, plugin, &())?;
    let mut output = Disk::at(&request.path);
    output.write("", &exported.bytes)?;
    Ok(Rendering::at(&output))
}

/// Fetches a book's missing pages and images again, and returns what is
/// still missing.
pub fn retry_missing(library: &str, downloader: Arc<dyn Downloader>, id: i64, report: Report) -> Result<Vec<Missing>> {
    let (_, progress) = following(report);
    Library::open(library)?.read_missing(id, &WebSource::new(vec![], downloader), &progress)
}

/// Fetches a book again from the origin of its pages, with their current
/// content, and replaces it in place. The book's id and details are kept.
pub fn refetch(library: &str, downloader: Arc<dyn Downloader>, id: i64, report: Report) -> Result<Fetched> {
    let mut library = Library::open(library)?;
    let kept = library.summary(id)?.source;
    let source = Origin::of(&kept)?.source(downloader)?;
    let (following, progress) = following(report);
    library.fetch(&source, FetchInto::Replacing(id), &kept, &progress)?;
    fetched(&library, id, &following)
}
