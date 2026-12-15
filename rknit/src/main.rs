//! `rknit`: the ReadKnit command-line tool. Each subcommand delegates
//! directly to `rknit-core`, adding only argument parsing, progress output on
//! stderr, and formatted results on stdout. `rknit mcp` exposes the library
//! over the Model Context Protocol (`mcp`), and `rknit browser-host` serves it
//! to the browser extension (`browser`) once installed via `rknit share`.

mod browser;
mod mcp;
#[cfg(all(unix, feature = "render-probe"))]
mod render_probe;
#[cfg(test)]
mod tests;

use clap::{Args, Parser, Subcommand};
use rknit_core::contract::{Disk, Error, Following, Output, ProgressTracker, Rendering, Result};
use rknit_core::ir::{Details, Missing, MissingKind};
use rknit_core::web::toc_discovery::{discover_toc_at, TocSource};
use rknit_core::web::{DefaultDownloader, Downloader, Origin, UrlDesc, WebSource};
use rknit_core::{FetchInto, Library, OutlineSection};
use rknit_plugins::chunks::{
    load_spec_uncached, tokenizer_presets, ChunkConfig, HeuristicTokenizer, Tokenizer, TokenizerCache,
};
use rknit_plugins::epub::cover_from_file;
use rknit_plugins::markdown::{escape_text, Markdown};
use rknit_plugins::{plugin_named, plugins, Settings};
use serde_json::json;
use std::collections::HashSet;
use std::io::Write;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

/// Turn web pages into books. Fetch pages into a local library and export them
/// to Reading, Embedding, PKB, and Cloud Doc formats.
#[derive(Parser)]
#[command(name = "rknit", version)]
struct Cli {
    /// Path to the SQLite library file. Overrides READKNIT_LIBRARY.
    #[cfg_attr(
        target_os = "macos",
        doc = "Defaults to $HOME/Library/Application Support/org.ahmed.ReadKnitApp/library.sqlite."
    )]
    #[cfg_attr(
        target_os = "linux",
        doc = "Keeps existing libraries. New libraries use readknit/library.sqlite under XDG_DATA_HOME or $HOME/.local/share."
    )]
    #[arg(long, global = true, value_name = "FILE")]
    library: Option<String>,
    /// Debug builds only: ignore site robots.txt rules when fetching
    #[cfg(debug_assertions)]
    #[arg(long, global = true)]
    ignore_robots: bool,
    /// Debug builds only: ignore Retry-After delays and keep requesting after repeated refusals
    #[cfg(debug_assertions)]
    #[arg(long, global = true)]
    ignore_refusals: bool,
    #[command(subcommand)]
    command: Command,
}

/// Downloader wrapper for debug builds that can override robots.txt and
/// refusal handling.
#[cfg(debug_assertions)]
struct Debugging {
    inner: Arc<dyn Downloader>,
    courtesy: rknit_core::web::Courtesy,
}

#[cfg(debug_assertions)]
impl Downloader for Debugging {
    fn download_url_content_as_string(&self, url: &str) -> Result<String> {
        self.inner.download_url_content_as_string(url)
    }

    fn download_page(&self, url: &str) -> Result<(String, String)> {
        self.inner.download_page(url)
    }

    fn download_html(&self, url: &str) -> Result<String> {
        self.inner.download_html(url)
    }

    fn is_html_url(&self, url: &str) -> Result<bool> {
        self.inner.is_html_url(url)
    }

    fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
        self.inner.download_url_content(url)
    }

    fn will_download(&self, urls: &[String]) {
        self.inner.will_download(urls)
    }

    fn courtesy(&self) -> rknit_core::web::Courtesy {
        self.courtesy
    }

    fn hold(&self, site: &str, wait: Option<std::time::Duration>) {
        self.inner.hold(site, wait)
    }
}

#[derive(Subcommand)]
enum Command {
    /// List candidate tables of contents found on a page (numbered from 1)
    Toc {
        url: String,
        /// Experimentally render pages in a temporary Chrome or Chromium profile
        #[cfg(all(unix, feature = "render-probe"))]
        #[arg(long)]
        render: bool,
        /// Include the nested list of pages in each table of contents
        #[arg(long)]
        pages: bool,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Fetch pages into a new book and print its ID
    Fetch(Fetch),
    /// List books in the library, newest first
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show a book's metadata, source, missing items, and numbered outline
    Show {
        id: i64,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Search all books for sections containing every given word (substring
    /// match), ranked best match first
    Search {
        /// Words to search for (each at least three characters long)
        #[arg(required = true, value_name = "WORD")]
        words: Vec<String>,
        /// Maximum number of matching sections to print
        #[arg(long, value_name = "N", default_value_t = 20)]
        limit: u32,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Print one section of a book as Markdown
    Read {
        id: i64,
        /// Section number from the book's outline (starting at 1)
        section: u16,
    },
    /// Update a book's metadata; unspecified fields are left unchanged
    Edit {
        id: i64,
        #[command(flatten)]
        details: DetailFlags,
    },
    /// Delete a book from the library
    Delete { id: i64 },
    /// Export a book in a Reading, Embedding, PKB, or Cloud Doc format
    /// (multi-file formats are written as a .zip archive)
    Export(Export),
    /// List supported embedding tokenizers and cache status, or download one with --pull
    Tokenizers {
        /// Download and cache a tokenizer preset, Hugging Face `org/model`
        /// slug, or direct URL
        #[arg(long, value_name = "SPEC")]
        pull: Option<String>,
        /// Output presets as JSON
        #[arg(long)]
        json: bool,
    },
    /// Retry downloading a book's missing pages and images, and report any items still missing
    Retry {
        id: i64,
        /// Experimentally render missing pages in a temporary Chrome or Chromium profile
        #[cfg(all(unix, feature = "render-probe"))]
        #[arg(long)]
        render: bool,
        /// Abort on the first failure: if any page or image fails, store nothing
        #[arg(long)]
        strict: bool,
    },
    /// Re-fetch a book's pages from its original source and replace its content in place
    Refetch {
        id: i64,
        /// Experimentally render pages in a temporary Chrome or Chromium profile
        #[cfg(all(unix, feature = "render-probe"))]
        #[arg(long)]
        render: bool,
        /// Abort on the first failure: if any page or image fails, leave the book unchanged
        #[arg(long)]
        strict: bool,
    },
    /// Start a Model Context Protocol (MCP) server over stdio for AI assistants
    Mcp,
    /// Install the native messaging host so the ReadKnit browser extension can
    /// share this library on macOS or Linux once sharing is enabled in Settings
    Share {
        /// Browser extension ID (32 lowercase letters a-p, shown in the
        /// extension's Settings and on the browser's extensions page)
        #[arg(long = "extension", required = true, value_name = "ID")]
        extensions: Vec<String>,
        /// Target browser: chrome, chromium, edge, or brave [default: chrome]
        #[arg(long, value_name = "NAME")]
        browser: Option<String>,
        /// Custom native messaging hosts directory instead of the default for --browser
        #[arg(long, value_name = "FOLDER", conflicts_with = "browser")]
        into: Option<PathBuf>,
    },
    /// Serve the library to a browser extension over native messaging until
    /// the connection closes (invoked by the host installed by `share`)
    BrowserHost,
}

#[derive(Args)]
struct Fetch {
    /// Experimentally render pages in a temporary Chrome or Chromium profile
    #[cfg(all(unix, feature = "render-probe"))]
    #[arg(long)]
    render: bool,
    /// Page URLs to fetch in order (or, with --toc, the single page containing
    /// the table of contents)
    #[arg(required = true, value_name = "URL")]
    urls: Vec<String>,
    /// Fetch pages from the numbered table of contents listed by `rknit toc`
    #[arg(long, value_name = "INDEX")]
    toc: Option<usize>,
    /// Exclude a page URL from the book (repeatable)
    #[arg(long, value_name = "URL")]
    exclude: Vec<String>,
    /// Also fetch linked same-site pages into an appendix
    #[arg(long)]
    follow_links: bool,
    #[command(flatten)]
    details: DetailFlags,
    /// Maximum number of concurrent downloads
    #[arg(long, value_name = "N")]
    jobs: Option<NonZeroUsize>,
    /// Abort on the first failure: if any page or image fails, store nothing
    #[arg(long)]
    strict: bool,
    /// Print the new book's summary as JSON instead of only its ID
    #[arg(long)]
    json: bool,
}

/// Optional book metadata flags. Omitted fields remain unchanged on `edit`,
/// or fall back to metadata from the first readable page on `fetch`.
#[derive(Args)]
struct DetailFlags {
    /// Book title
    #[arg(long)]
    title: Option<String>,
    /// Book author
    #[arg(long)]
    author: Option<String>,
    /// Book publisher
    #[arg(long)]
    publisher: Option<String>,
    /// Book description
    #[arg(long)]
    description: Option<String>,
    /// BCP 47 language code (for example, "en" or "nl")
    #[arg(long, value_name = "CODE")]
    lang: Option<String>,
}

impl DetailFlags {
    fn gives_none(&self) -> bool {
        [
            &self.title,
            &self.author,
            &self.publisher,
            &self.description,
            &self.lang,
        ]
        .iter()
        .all(|given| given.is_none())
    }

    /// Returns `details` with each given detail replacing its value.
    fn over(self, details: Details) -> Details {
        Details {
            title: self.title.unwrap_or(details.title),
            author: self.author.unwrap_or(details.author),
            publisher: self.publisher.unwrap_or(details.publisher),
            description: self.description.unwrap_or(details.description),
            lang_code: self.lang.unwrap_or(details.lang_code),
        }
    }
}

/// The formats that an EPUB-only flag or a chunks-only flag conflicts with:
/// every other format.
const NOT_EPUB: [&str; 9] = [
    "markdown", "jsonl", "chunks", "obsidian", "textpack", "logseq", "roam", "notion", "html",
];
const NOT_CHUNKS: [&str; 9] = [
    "epub", "markdown", "jsonl", "obsidian", "textpack", "logseq", "roam", "notion", "html",
];

#[derive(Args)]
struct Export {
    id: i64,
    #[command(flatten)]
    format: ExportFormat,
    /// Cover image file for the EPUB (PNG, JPEG, or SVG)
    #[arg(long, value_name = "IMAGE", conflicts_with_all = NOT_EPUB)]
    cover: Option<String>,
    /// Custom CSS file for the EPUB, applied on top of ReadKnit's default stylesheet
    #[arg(long, value_name = "FILE", conflicts_with_all = NOT_EPUB)]
    css: Option<String>,
    /// Tokenizer for --chunks: preset ID (`heuristic`, `cl100k_base`,
    /// `o200k_base`, `voyage-3`, `bge-small-en-v1.5`, `bge-m3`, ...),
    /// Hugging Face `org/model` slug, direct URL, or `.tiktoken` / `tokenizer.json` path
    #[arg(long, value_name = "SPEC", conflicts_with_all = NOT_CHUNKS)]
    tokenizer: Option<String>,
    /// Maximum tokens per chunk for --chunks [default: 512]
    #[arg(long, value_name = "N", conflicts_with_all = NOT_CHUNKS)]
    max_tokens: Option<usize>,
    /// Trailing token overlap between consecutive chunks within a section for --chunks [default: 64]
    #[arg(long, value_name = "N", conflicts_with_all = NOT_CHUNKS)]
    overlap_tokens: Option<usize>,
    /// Omit the `Book > Section > Heading` context prefix in --chunks
    #[arg(long, conflicts_with_all = NOT_CHUNKS)]
    no_heading_context: bool,
    /// Omit image `alt` descriptions from --chunks plain text
    #[arg(long, conflicts_with_all = NOT_CHUNKS)]
    no_image_alt: bool,
}

/// Target export format and output path. Exactly one format flag is required.
#[derive(Args)]
#[group(required = true, multiple = false)]
struct ExportFormat {
    /// Export as an EPUB file
    #[arg(long, value_name = "FILE")]
    epub: Option<String>,
    /// Export as a .zip archive of Markdown files
    #[arg(long, value_name = "FILE")]
    markdown: Option<String>,
    /// Export as a JSONL file (one JSON record per section)
    #[arg(long, value_name = "FILE")]
    jsonl: Option<String>,
    /// Export as a JSONL file of structure-preserving embedding chunks
    #[arg(long, value_name = "FILE")]
    chunks: Option<String>,
    /// Export as a .zip archive of an Obsidian / Foam vault
    #[arg(long, value_name = "FILE")]
    obsidian: Option<String>,
    /// Export as a TextBundle v2 .textpack archive (Bear, Ulysses, Craft)
    #[arg(long, value_name = "FILE")]
    textpack: Option<String>,
    /// Export as a .zip archive of Logseq outliner pages
    #[arg(long, value_name = "FILE")]
    logseq: Option<String>,
    /// Export as a Roam Research graph JSON file (.roam.json)
    #[arg(long, value_name = "FILE")]
    roam: Option<String>,
    /// Export as a Notion Markdown & CSV .zip archive
    #[arg(long, value_name = "FILE")]
    notion: Option<String>,
    /// Export as a single self-contained HTML file (Google Docs & Confluence)
    #[arg(long, value_name = "FILE")]
    html: Option<String>,
}

impl ExportFormat {
    /// Returns the requested format, as the id of the plugin that writes it,
    /// and the output file.
    fn asked(self) -> (&'static str, String) {
        let ExportFormat {
            epub,
            markdown,
            jsonl,
            chunks,
            obsidian,
            textpack,
            logseq,
            roam,
            notion,
            html,
        } = self;
        [
            ("epub", epub),
            ("markdown", markdown),
            ("jsonl", jsonl),
            ("chunks", chunks),
            ("obsidian", obsidian),
            ("textpack", textpack),
            ("logseq", logseq),
            ("roam", roam),
            ("notion", notion),
            ("html", html),
        ]
        .into_iter()
        .find_map(|(format, file)| Some((format, file?)))
        .expect("the command line takes an export with one format")
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // Stdout is not locked for the whole command, because `rknit mcp` writes
    // to it from another thread.
    match run(cli, Arc::new(DefaultDownloader), &mut std::io::stdout()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {}", error.cause);
            ExitCode::FAILURE
        }
    }
}

/// Runs one command. Downloads go through `downloader` and the result is
/// written to `out`.
fn run(cli: Cli, downloader: Arc<dyn Downloader>, out: &mut dyn Write) -> Result<()> {
    #[cfg(all(unix, feature = "render-probe"))]
    let downloader: Arc<dyn Downloader> = match &cli.command {
        Command::Toc { render: true, .. }
        | Command::Fetch(Fetch { render: true, .. })
        | Command::Retry { render: true, .. }
        | Command::Refetch { render: true, .. } => Arc::new(render_probe::Rendered::start(downloader)?),
        _ => downloader,
    };
    #[cfg(debug_assertions)]
    let downloader: Arc<dyn Downloader> = Arc::new(Debugging {
        inner: downloader,
        courtesy: rknit_core::web::Courtesy {
            robots: !cli.ignore_robots,
            refusals: !cli.ignore_refusals,
        },
    });
    let Cli { library, command, .. } = cli;
    // Resolve the library path: explicit `--library` flag, or the shared default.
    let library_path = || match &library {
        Some(path) => Ok(path.clone()),
        None => Library::shared_path(),
    };
    let open = || Library::open(&library_path()?);
    match command {
        Command::Toc { url, pages, json, .. } => {
            let candidates = discover_toc_at(&url, downloader.as_ref())?;
            if json {
                writeln!(out, "{:#}", json!(candidates))?;
                return Ok(());
            }
            if candidates.is_empty() {
                eprintln!("No table of contents found at {}", url);
            }
            for (candidate, index) in candidates.iter().zip(1..) {
                let page_word = if candidate.url_count == 1 { "page" } else { "pages" };
                let label = if candidate.label.is_empty() {
                    match candidate.source {
                        TocSource::Navigation => "Links on this page",
                        TocSource::ArticleList => "Article list",
                        TocSource::Feed => "Feed",
                        TocSource::SitemapXml => "Sitemap",
                    }
                } else {
                    candidate.label.as_str()
                };
                writeln!(
                    out,
                    "{}. {} ({}, {} {})",
                    index,
                    label,
                    candidate.source.name(),
                    candidate.url_count,
                    page_word
                )?;
                if pages {
                    write_pages(out, &candidate.urls, 1)?;
                }
            }
            Ok(())
        }
        Command::Fetch(fetch) => fetch_book(fetch, &mut open()?, downloader, out),
        Command::List { json } => {
            let documents = open()?.documents()?;
            if json {
                writeln!(out, "{:#}", json!(documents))?;
                return Ok(());
            }
            for document in documents {
                let missing = match document.missing.len() {
                    0 => String::new(),
                    count => format!(", {} missing", count),
                };
                let sections = if document.section_count == 1 {
                    "section"
                } else {
                    "sections"
                };
                writeln!(
                    out,
                    "{:>4}  {} ({} {}{})",
                    document.id, document.details.title, document.section_count, sections, missing
                )?;
            }
            Ok(())
        }
        Command::Show { id, json } => show(&open()?, id, json, out),
        Command::Search { words, limit, json } => {
            let query = words.join(" ");
            let hits = open()?.search(&query, limit)?;
            if json {
                writeln!(out, "{:#}", json!(hits))?;
                return Ok(());
            }
            if hits.is_empty() {
                eprintln!("No matching sections found for {:?}", query);
            }
            for hit in hits {
                writeln!(
                    out,
                    "{:>4} {:>4}  {}: {}",
                    hit.document_id, hit.display_order, hit.document_title, hit.title
                )?;
                let excerpt: String = hit
                    .excerpt
                    .iter()
                    .map(|part| {
                        if part.matched {
                            format!("**{}**", part.text)
                        } else {
                            part.text.clone()
                        }
                    })
                    .collect();
                writeln!(out, "{:>11}{}", "", excerpt)?;
            }
            Ok(())
        }
        Command::Read { id, section } => {
            let section = open()?.section(id, section)?;
            let content = Markdown {
                href: &|href| href.to_string(),
                linked_anchors: &HashSet::new(),
            }
            .blocks(&section.blocks);
            writeln!(out, "# {}", escape_text(&section.title))?;
            if !content.is_empty() {
                writeln!(out, "\n{}", content)?;
            }
            Ok(())
        }
        Command::Edit { id, details } => {
            if details.gives_none() {
                return Err(Error::new(
                    "Nothing to change: specify at least one of --title, --author, --publisher, --description, or --lang",
                ));
            }
            let mut library = open()?;
            let details = details.over(library.summary(id)?.details);
            library.update_details(id, &details)
        }
        Command::Delete { id } => open()?.delete_document(id),
        Command::Export(export) => export_book(export, &library_path()?, &open()?, downloader.as_ref(), out),
        Command::Tokenizers { pull, json } => {
            manage_tokenizers(&library_path()?, pull.as_deref(), json, downloader.as_ref(), out)
        }
        Command::Retry { id, strict, .. } => {
            let mut library = open()?;
            let source = WebSource::new(vec![], downloader);
            let missing = followed(strict, |progress| library.read_missing(id, &source, progress))?;
            write_missing(out, &missing)
        }
        Command::Mcp => mcp::serve(library_path()?, downloader).map_err(Error::new),
        Command::Share {
            extensions,
            browser,
            into,
        } => {
            let folder = match into {
                Some(folder) => folder,
                None => browser::hosts_folder(browser.as_deref().unwrap_or("chrome"))?,
            };
            let library = library_path()?;
            let manifest = browser::install(&folder, &std::env::current_exe()?, &library, &extensions)?;
            writeln!(
                out,
                "Installed native messaging host at {} for library {}",
                manifest.display(),
                library
            )?;
            Ok(())
        }
        Command::BrowserHost => browser::serve(&library_path()?, &mut std::io::stdin().lock(), out),
        Command::Refetch { id, strict, .. } => {
            let mut library = open()?;
            let summary = library.summary(id)?;
            let source = Origin::of(&summary.source)?.source(downloader)?;
            followed(strict, |progress| {
                library.fetch(&source, FetchInto::Replacing(id), &summary.source, progress)
            })?;
            writeln!(out, "{}", id)?;
            Ok(())
        }
    }
}

/// Runs a fetch while streaming progress to stderr, then prints a summary of
/// any failed downloads afterward regardless of whether the fetch succeeded.
fn followed<T>(strict: bool, read: impl FnOnce(&Arc<dyn ProgressTracker>) -> Result<T>) -> Result<T> {
    let following = Arc::new(Following::new(strict, |progress, failure| match failure {
        Some(failure) => eprintln!("Failed: {}: {}", failure.url, failure.cause),
        None => eprintln!(
            "{} of {} pages, {} of {} images",
            progress.pages.done, progress.pages.coming, progress.images.done, progress.images.coming
        ),
    }));
    let tracker: Arc<dyn ProgressTracker> = following.clone();
    let result = read(&tracker);
    let failures = following.progress().failures;
    if !failures.is_empty() {
        eprintln!("{} failed:", failures.len());
        for failure in failures {
            eprintln!("  {}: {}", failure.url, failure.cause);
        }
    }
    result
}

/// Fetches the pages named by a `fetch` command into a new book. The book's
/// source records where the pages came from, so any client can fetch them
/// again.
fn fetch_book(fetch: Fetch, library: &mut Library, downloader: Arc<dyn Downloader>, out: &mut dyn Write) -> Result<()> {
    let (origin, listed) = match fetch.toc {
        None => {
            let links: Vec<UrlDesc> = fetch
                .urls
                .iter()
                .map(|url| UrlDesc {
                    url: url.clone(),
                    ..Default::default()
                })
                .collect();
            let origin = Origin {
                address: fetch.urls[0].clone(),
                toc: "links".to_string(),
                toc_label: "Links given on the command line".to_string(),
                links: Some(links.clone()),
                ..Default::default()
            };
            (origin, links)
        }
        Some(index) => {
            let [address] = fetch.urls.as_slice() else {
                return Err(Error::new(
                    "--toc inspects a single page's table of contents; pass only one URL",
                ));
            };
            let mut candidates = discover_toc_at(address, downloader.as_ref())?;
            if candidates.is_empty() {
                return Err(Error::new(format!("No table of contents found at {}", address)));
            }
            if index == 0 || index > candidates.len() {
                let found = if candidates.len() == 1 {
                    "only 1 was found".to_string()
                } else {
                    format!("`rknit toc` lists {} tables of contents", candidates.len())
                };
                return Err(Error::new(format!(
                    "{} has no table of contents #{}: {}",
                    address, index, found
                )));
            }
            let candidate = candidates.swap_remove(index - 1);
            (Origin::found(address, &candidate), candidate.urls)
        }
    };
    let origin = Origin {
        excluded: fetch.exclude,
        follow_internal_links: fetch.follow_links,
        ..origin
    };
    let read = origin.source_of(&listed, downloader);
    let read = WebSource {
        jobs: fetch.jobs.map_or(read.jobs, NonZeroUsize::get),
        ..read
    };
    let details = fetch.details.over(Details::default());
    let id = followed(fetch.strict, |progress| {
        library.fetch(&read, FetchInto::NewDocument(&details), &origin.json(), progress)
    })?;
    if fetch.json {
        writeln!(out, "{:#}", json!(library.summary(id)?))?;
    } else {
        writeln!(out, "{}", id)?;
    }
    Ok(())
}

/// Prints a book without its content. As JSON, the output is the book's
/// summary as the engine serializes it, plus the `sections` of its outline.
fn show(library: &Library, id: i64, json: bool, out: &mut dyn Write) -> Result<()> {
    let summary = library.summary(id)?;
    let outline = library.outline(id)?;
    if json {
        let mut book = json!(summary);
        book["sections"] = json!(outline.sections);
        writeln!(out, "{:#}", book)?;
        return Ok(());
    }
    let details = &summary.details;
    let mut lines = vec![
        ("Id", summary.id.to_string()),
        ("Title", details.title.clone()),
        ("Author", details.author.clone()),
        ("Publisher", details.publisher.clone()),
        ("Language", details.lang_code.clone()),
        ("Description", details.description.clone()),
    ];
    // Books stored before origins were recorded have no source metadata.
    if let Ok(origin) = Origin::of(&summary.source) {
        lines.push(("From", origin.address));
        lines.push(("Pages", format!("{} ({})", origin.toc_label, origin.toc)));
        lines.extend(origin.excluded.into_iter().map(|url| ("Excluded", url)));
        if origin.follow_internal_links {
            lines.push(("Linked pages", "included in appendix".to_string()));
        }
    }
    for (name, value) in lines.iter().filter(|(_, value)| !value.is_empty()) {
        writeln!(out, "{:<14}{}", format!("{}:", name), value)?;
    }
    write_missing(out, &summary.missing)?;
    writeln!(out)?;
    write_outline(out, &outline.sections, 0)
}

/// Writes one line for each missing page or image, or a line stating that
/// nothing is missing.
fn write_missing(out: &mut dyn Write, missing: &[Missing]) -> Result<()> {
    if missing.is_empty() {
        writeln!(out, "Nothing is missing")?;
    }
    for item in missing {
        let kind = match item.kind {
            MissingKind::Page => "page",
            MissingKind::Image => "image",
        };
        writeln!(out, "Missing {} {}: {}", kind, item.address, item.reason)?;
    }
    Ok(())
}

/// Writes a book's sections, each after its number, indented under its
/// parent section.
fn write_outline(out: &mut dyn Write, sections: &[OutlineSection], depth: usize) -> Result<()> {
    for section in sections {
        writeln!(
            out,
            "{:>4}  {}{}",
            section.display_order,
            "  ".repeat(depth),
            section.title
        )?;
        write_outline(out, &section.sections, depth + 1)?;
    }
    Ok(())
}

/// Writes the pages of a table of contents, each with its title if it has
/// one, indented under its parent page.
fn write_pages(out: &mut dyn Write, pages: &[UrlDesc], depth: usize) -> Result<()> {
    for page in pages {
        let title = if page.title.is_empty() {
            String::new()
        } else {
            format!("{}  ", page.title)
        };
        writeln!(out, "{}{}{}", "  ".repeat(depth), title, page.url)?;
        write_pages(out, &page.sub_urls, depth + 1)?;
    }
    Ok(())
}

/// Lists supported tokenizer presets or downloads one into the shared cache.
fn manage_tokenizers(
    library_path: &str,
    pull: Option<&str>,
    as_json: bool,
    downloader: &dyn Downloader,
    out: &mut dyn Write,
) -> Result<()> {
    let cache = TokenizerCache::beside_library(library_path);
    if let Some(spec) = pull {
        let Some(cache) = &cache else {
            return Err(Error::new(format!(
                "No folder to store the tokenizer in: the library {} is not a file in a folder on disk",
                library_path
            )));
        };
        let (_, saved) = cache.load_or_download(spec, |url| {
            eprintln!("Downloading tokenizer {} from {}...", spec, url);
            downloader.download_url_content(url)
        })?;
        match saved {
            Some(path) => writeln!(out, "{}", path.display())?,
            None => writeln!(out, "heuristic")?,
        }
        return Ok(());
    }

    let cached = cache
        .as_ref()
        .map(TokenizerCache::cached_preset_ids)
        .unwrap_or_else(|| ["heuristic".to_string()].into_iter().collect());
    let presets = tokenizer_presets();
    if as_json {
        let entries: Vec<_> = presets
            .into_iter()
            .map(|p| {
                let is_cached = cached.contains(&p.id);
                json!({
                    "id": p.id,
                    "label": p.label,
                    "models": p.models,
                    "format": p.format,
                    "download_url": p.download_url,
                    "size_bytes": p.size_bytes,
                    "cached": is_cached,
                })
            })
            .collect();
        writeln!(out, "{:#}", json!(entries))?;
        return Ok(());
    }
    for preset in presets {
        let status = if preset.size_bytes == 0 {
            "built-in".to_string()
        } else if cached.contains(&preset.id) {
            "cached".to_string()
        } else {
            format!("{:.1} MB", preset.size_bytes as f64 / 1_000_000.0)
        };
        writeln!(
            out,
            "{:<22} {:<10} {} ({})",
            preset.id,
            format!("[{}]", status),
            preset.label,
            preset.models.join(", ")
        )?;
    }
    Ok(())
}

fn build_chunk_config(export: &Export) -> ChunkConfig {
    let defaults = ChunkConfig::default();
    let max_tokens = export.max_tokens.unwrap_or(defaults.max_tokens);
    let overlap_tokens = export
        .overlap_tokens
        .unwrap_or_else(|| defaults.overlap_tokens.min(max_tokens.saturating_sub(1)));
    ChunkConfig {
        max_tokens,
        overlap_tokens,
        prepend_heading_path: !export.no_heading_context,
        include_image_alt: !export.no_image_alt,
    }
}

fn load_export_tokenizer(
    spec_opt: Option<&str>,
    library_path: &str,
    downloader: &dyn Downloader,
) -> Result<Box<dyn Tokenizer>> {
    let spec = spec_opt.unwrap_or("heuristic");
    match TokenizerCache::beside_library(library_path) {
        Some(cache) => Ok(cache
            .load_or_download(spec, |url| {
                eprintln!("Downloading tokenizer {} from {}...", spec, url);
                downloader.download_url_content(url)
            })?
            .0),
        None => load_spec_uncached(spec, |url| downloader.download_url_content(url)),
    }
}

/// Exports a book in the requested format using the built-in plugin and prints
/// the output path.
fn export_book(
    export: Export,
    library_path: &str,
    library: &Library,
    downloader: &dyn Downloader,
    out: &mut dyn Write,
) -> Result<()> {
    let chunks = build_chunk_config(&export);
    let (format, file) = export.format.asked();

    // Pass CLI settings to the built-in plugins; load a custom tokenizer only for chunks.
    let css = match &export.css {
        Some(css) => {
            std::fs::read_to_string(css).map_err(|e| Error::new(format!("Could not read stylesheet {}: {}", css, e)))?
        }
        None => String::new(),
    };
    let cover = export.cover.as_deref().map(cover_from_file).transpose()?;
    let tokenizer: Box<dyn Tokenizer> = match format {
        "chunks" => load_export_tokenizer(export.tokenizer.as_deref(), library_path, downloader)?,
        _ => Box::new(HeuristicTokenizer),
    };
    let plugins = plugins(Settings {
        css,
        cover,
        chunks,
        tokenizer: tokenizer.as_ref(),
    });
    let plugin =
        plugin_named(&plugins, format).ok_or_else(|| Error::new(format!("Unsupported export format: {}", format)))?;

    let exported = rknit_core::export(&library.document(export.id)?, plugin, &())?;
    let mut output = Disk::at(file);
    output.write("", &exported.bytes)?;
    let rendering = Rendering::at(&output);
    for path in rendering.paths {
        writeln!(out, "{}", path)?;
    }
    Ok(())
}
