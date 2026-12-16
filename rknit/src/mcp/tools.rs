//! Blocking implementations of each MCP tool over the library file and
//! downloader. Each library call opens and closes the SQLite connection on
//! demand. Field doc comments on the input types below become the JSON Schema
//! descriptions seen by MCP clients.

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

/// Input for `discover_toc`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct Page {
    /// URL of the page to inspect for tables of contents (such as a book's
    /// index page, a documentation page with a sidebar, or a blog archive).
    pub url: String,
}

/// Input identifying a book in the library.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct Book {
    /// Book ID returned by `fetch` or `list_documents`.
    pub id: i64,
}

/// Optional book metadata fields. Omitted fields are left unset or unchanged.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GivenDetails {
    /// Book title.
    pub title: Option<String>,
    /// Book author.
    pub author: Option<String>,
    /// Book publisher (defaults to the site's hostname for web pages).
    pub publisher: Option<String>,
    /// Short summary describing what the book is about.
    pub description: Option<String>,
    /// BCP 47 language code for the book's text (for example, `"en"`, `"nl"`, or `"it"`).
    pub lang_code: Option<String>,
}

impl GivenDetails {
    /// Merges any provided fields over `kept`.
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

/// Input for `fetch`: either explicit page URLs (`urls`) or a discovered table
/// of contents (`url` with `toc`).
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct Fetch {
    /// Explicit page URLs to fetch in reading order (each becomes a chapter).
    /// Provide either `urls` or `url` together with `toc`.
    pub urls: Option<Vec<String>>,
    /// URL of the page passed to `discover_toc`. Provide together with `toc`.
    pub url: Option<String>,
    /// Discovery method (`source`) of the chosen candidate from `discover_toc`
    /// (`navigation`, `article_list`, `feed`, or `sitemap_xml`).
    pub toc: Option<String>,
    /// Label of the chosen table of contents, used to disambiguate candidates
    /// with the same `source`. Defaults to the first matching candidate.
    pub toc_label: Option<String>,
    /// Exact page URLs from the table of contents to exclude. Excluding a
    /// parent page does not exclude its nested subpages; list them explicitly
    /// to skip them too.
    pub exclude: Option<Vec<String>>,
    /// Also fetch linked same-site pages into an appendix. Defaults to `false`.
    pub follow_internal_links: Option<bool>,
    /// Optional metadata overrides. Omitted fields default to metadata from
    /// the first readable page (title, description, language, author, and host
    /// as publisher).
    pub details: Option<GivenDetails>,
}

impl Fetch {
    /// Builds the `Origin` record stored with the book so it can be refetched later.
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
                    urls.iter()
                        .map(|url| UrlDesc {
                            url: url.clone(),
                            ..Default::default()
                        })
                        .collect()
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
                "Provide either `urls` (page URLs in reading order) or `url` together with `toc` (from `discover_toc`)",
            )),
        }
    }
}

/// Result returned by `fetch` and `refetch`: stored book summary plus all
/// download failures encountered during the fetch.
#[derive(Debug, Serialize)]
pub struct Fetched {
    #[serde(flatten)]
    pub document: DocumentSummary,
    pub failed: Vec<Failure>,
}

/// Book summary combined with its nested section outline.
#[derive(Debug, Serialize)]
pub struct Outlined {
    #[serde(flatten)]
    pub document: DocumentSummary,
    pub sections: Vec<OutlineSection>,
}

/// Input for `read_section`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SectionOfBook {
    /// Book ID.
    pub id: i64,
    /// 1-based section index (`display_order`) from `get_document`.
    pub section: u16,
}

/// Input for `search`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct Search {
    /// Space-separated search terms. A section matches when it contains every
    /// term as a case- and accent-insensitive substring ("torch" matches
    /// "PyTorch"). Terms shorter than three characters are ignored.
    pub query: String,
    /// Maximum number of matching sections to return (default: 20).
    pub limit: Option<u32>,
}

/// Input for `update_details`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateDetails {
    /// Book ID.
    pub id: i64,
    #[serde(flatten)]
    pub details: GivenDetails,
}

/// Supported export formats.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// Single `.epub` e-book file.
    Epub,
    /// `.zip` archive of Markdown files (`README.md`, one file per section,
    /// and local images).
    Markdown,
    /// Single `.jsonl` file with one JSON record per section (plain text,
    /// XHTML, and metadata).
    Jsonl,
    /// Single `.jsonl` file of structure-preserving embedding chunks sized by
    /// a tokenizer.
    Chunks,
    /// `.zip` archive of an Obsidian / Foam vault with YAML frontmatter,
    /// `_Index.md`, `[[Wikilinks#Heading]]`, and `![[Images/...]]`.
    Obsidian,
    /// Single TextBundle v2 `.textpack` archive for Bear, Ulysses, and Craft.
    Textpack,
    /// `.zip` archive of Logseq outliner pages (`pages/*.md` and
    /// `assets/Images/*`).
    Logseq,
    /// Single Roam Research import-ready graph JSON file (`.roam.json`).
    Roam,
    /// Single Notion Markdown & CSV archive (`.notion.zip`) with nested
    /// subpage folders and `Chapters.csv`.
    Notion,
    /// Single self-contained `.html` file with embedded base64 images for
    /// Google Docs and Confluence.
    Html,
}

impl Format {
    /// Returns the plugin ID corresponding to this format.
    fn id(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|id| id.as_str().map(String::from))
            .unwrap_or_default()
    }
}

/// Tokenizer preset entry together with whether it is cached locally.
#[derive(Debug, Serialize)]
pub struct ListedTokenizer {
    #[serde(flatten)]
    pub preset: TokenizerPreset,
    pub cached: bool,
}

/// Input for `export`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct Export {
    /// Book ID.
    pub id: i64,
    pub format: Format,
    /// Absolute output file path (`~` is not expanded): `.epub`, `.jsonl`,
    /// `.textpack`, `.roam.json`, `.notion.zip`, `.html`, or `.zip` for
    /// `markdown`, `obsidian`, and `logseq`. Missing parent directories are
    /// created, and any existing file is overwritten.
    pub path: String,
    /// For `epub`: path to a PNG, JPEG, or SVG cover image file. Omit for no
    /// cover image.
    pub cover_image: Option<String>,
    /// For `epub`: raw CSS text (not a file path) applied on top of ReadKnit's
    /// default reader stylesheet.
    pub css: Option<String>,
    /// For `chunks`: tokenizer spec—a preset ID (`heuristic`, `cl100k_base`,
    /// `o200k_base`, `voyage-3`, `bge-small-en-v1.5`, `bge-m3`,
    /// `nomic-embed-text-v1.5`, `qwen3-embedding`), Hugging Face `org/model`
    /// slug, direct URL, or local `.tiktoken` / `tokenizer.json` path.
    /// Defaults to `heuristic`.
    pub tokenizer: Option<String>,
    /// For `chunks`: maximum tokens per chunk (default: 512).
    pub max_tokens: Option<usize>,
    /// For `chunks`: trailing token overlap between consecutive chunks within
    /// a section (default: 64).
    pub overlap_tokens: Option<usize>,
    /// For `chunks`: prepend a `Book > Section > Heading` breadcrumb line
    /// (default: `true`).
    pub prepend_heading_path: Option<bool>,
    /// For `chunks`: include image `alt` descriptions in plain-text output
    /// (default: `true`).
    pub include_image_alt: Option<bool>,
}

/// Returns the tables of contents found for the page at `url`, best first.
pub fn discover_toc(downloader: &dyn Downloader, url: &str) -> Result<Vec<TocCandidate>> {
    toc_discovery::discover_toc_at(url, downloader)
}

/// Callback invoked on download threads after each completed download (serialized
/// and in completion order).
pub type Report = Box<dyn Fn(&Progress) + Send + Sync>;

/// Tracks fetch progress for an MCP tool call. `report` receives each progress
/// update, and the fetch continues past individual download failures. Returns
/// both the concrete `Following` tracker (to inspect failures afterward) and a
/// trait object for the engine.
fn following(report: Report) -> (Arc<Following>, Arc<dyn ProgressTracker>) {
    let following = Arc::new(Following::new(false, move |progress, _| report(progress)));
    (following.clone(), following)
}

/// Builds a `Fetched` response for document `id` using the failures recorded by
/// `following`.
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
    let mut library = Library::open_mcp(library, true)?;
    let id = library.fetch(&source, FetchInto::NewDocument(&details), &origin.json(), &progress)?;
    fetched(&library, id, &following)
}

/// Returns every book in the library, newest first.
pub fn list_documents(library: &str) -> Result<Vec<DocumentSummary>> {
    Library::open_mcp(library, false)?.documents()
}

/// Returns book `id` with its outline.
pub fn get_document(library: &str, id: i64) -> Result<Outlined> {
    let library = Library::open_mcp(library, false)?;
    Ok(Outlined {
        document: library.summary(id)?,
        sections: library.outline(id)?.sections,
    })
}

/// Returns one section of a book as Markdown, under its title. Its links
/// keep the URLs they had in the page, while downloaded images use their
/// stored asset paths.
pub fn read_section(library: &str, request: SectionOfBook) -> Result<String> {
    let section = Library::open_mcp(library, false)?.section(request.id, request.section)?;
    let content = Markdown {
        href: &|href| href.to_string(),
        linked_anchors: &HashSet::new(),
    }
    .blocks(&section.blocks);
    Ok(format!("# {}\n\n{}", escape_text(&section.title), content))
}

/// Searches all books for sections matching every word in `request.query`,
/// ranked by relevance.
pub fn search(library: &str, request: Search) -> Result<Vec<SearchHit>> {
    Library::open_mcp(library, false)?.search(&request.query, request.limit.unwrap_or(20))
}

/// Updates only the specified metadata fields on a book and returns the
/// updated summary.
pub fn update_details(library: &str, request: UpdateDetails) -> Result<DocumentSummary> {
    let mut library = Library::open_mcp(library, true)?;
    let details = request.details.over(library.summary(request.id)?.details);
    library.update_details(request.id, &details)?;
    library.summary(request.id)
}

/// Deletes a book from the library and returns its previous summary.
pub fn delete_document(library: &str, id: i64) -> Result<DocumentSummary> {
    let mut library = Library::open_mcp(library, true)?;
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
    let library = Library::open_mcp(library_path, false)?;
    let document = library.document(request.id)?;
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
    let plugin =
        plugin_named(&plugins, &format).ok_or_else(|| Error::new(format!("Unsupported export format: {}", format)))?;

    let exported = rknit_core::export(&document, plugin, &())?;
    let mut output = Disk::at(&request.path);
    output.write("", &exported.bytes)?;
    Ok(Rendering::at(&output))
}

/// Retries missing pages and images for book `id` and returns any items still missing.
pub fn retry_missing(library: &str, downloader: Arc<dyn Downloader>, id: i64, report: Report) -> Result<Vec<Missing>> {
    let (_, progress) = following(report);
    Library::open_mcp(library, true)?.read_missing(id, &WebSource::new(vec![], downloader), &progress)
}

/// Re-fetches book `id` from its stored origin and replaces its content in place,
/// preserving its ID and metadata.
pub fn refetch(library: &str, downloader: Arc<dyn Downloader>, id: i64, report: Report) -> Result<Fetched> {
    let mut library = Library::open_mcp(library, true)?;
    let kept = library.summary(id)?.source;
    let source = Origin::of(&kept)?.source(downloader)?;
    let (following, progress) = following(report);
    library.fetch(&source, FetchInto::Replacing(id), &kept, &progress)?;
    fetched(&library, id, &following)
}
