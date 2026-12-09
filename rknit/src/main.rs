//! `rknit`: the ReadKnit command-line program. It is a client of the core
//! like any other (`CONTEXT.md`, *What a client does*): each command calls
//! the core directly. This program adds only the command line, progress
//! reporting on stderr, and the result printed on stdout. `rknit mcp` serves
//! the library to an AI assistant instead (`mcp`). `rknit browser-host`
//! serves it to a browser extension (`browser`), after `rknit share` has
//! installed the host for that browser.

mod browser;
mod mcp;
#[cfg(test)]
mod tests;

use clap::{Args, Parser, Subcommand};
use rknit_core::contract::{Disk, Error, Following, Output, ProgressTracker, Rendering, Result};
use rknit_core::ir::{Details, Missing, MissingKind};
use rknit_core::web::toc_discovery::{discover_toc, TocCandidate};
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

/// Turns web pages into books. Fetches pages into a library and exports its
/// books in Reading, Embedding, PKB, and Cloud Doc formats.
#[derive(Parser)]
#[command(name = "rknit", version)]
struct Cli {
    /// The library file [default: the path in READKNIT_LIBRARY, otherwise the Mac app's library]
    #[arg(long, global = true, value_name = "FILE")]
    library: Option<String>,
    /// Debug builds only: fetch pages that a site's robots.txt disallows
    #[cfg(debug_assertions)]
    #[arg(long, global = true)]
    ignore_robots: bool,
    /// Debug builds only: do not wait the delay a site requests between
    /// requests, and keep requesting from a site that keeps refusing
    #[cfg(debug_assertions)]
    #[arg(long, global = true)]
    ignore_refusals: bool,
    #[command(subcommand)]
    command: Command,
}

/// A downloader for debug builds. It can ignore a site's robots.txt and
/// refusals, which every other downloader honors.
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
    /// Lists the tables of contents found for a page, numbered from 1
    Toc {
        url: String,
        /// Also list the pages of each table of contents, nested
        #[arg(long)]
        pages: bool,
        /// Print them as JSON
        #[arg(long)]
        json: bool,
    },
    /// Fetches pages into a new book and prints its id
    Fetch(Fetch),
    /// Lists the books in the library, newest first
    List {
        /// Print them as JSON
        #[arg(long)]
        json: bool,
    },
    /// Shows a book: its details, its source, its missing pages and images,
    /// and its outline with each section's number
    Show {
        id: i64,
        /// Print it as JSON
        #[arg(long)]
        json: bool,
    },
    /// Searches every book for sections that contain all of the given words,
    /// matching any part of a word, best match first. Each result shows its
    /// book, its section number, and the surrounding text with the matched
    /// words marked **like this**
    Search {
        /// The words to search for, each at least three letters long
        #[arg(required = true, value_name = "WORD")]
        words: Vec<String>,
        /// The maximum number of sections to list
        #[arg(long, value_name = "N", default_value_t = 20)]
        limit: u32,
        /// Print them as JSON
        #[arg(long)]
        json: bool,
    },
    /// Prints one section of a book as Markdown
    Read {
        id: i64,
        /// The section's number in the book's outline
        section: u16,
    },
    /// Changes a book's details. Only the given details change
    Edit {
        id: i64,
        #[command(flatten)]
        details: DetailFlags,
    },
    /// Removes a book from the library
    Delete { id: i64 },
    /// Writes a book as one file in a Reading, Embedding, PKB, or Cloud Doc
    /// format. A multi-file format is zipped
    Export(Export),
    /// Lists supported embedding tokenizers (and whether each is cached), or
    /// downloads one with --pull
    Tokenizers {
        /// Download and cache a tokenizer preset, HuggingFace `org/model`
        /// slug, or URL
        #[arg(long, value_name = "SPEC")]
        pull: Option<String>,
        /// Print presets as JSON
        #[arg(long)]
        json: bool,
    },
    /// Fetches a book's missing pages and images again, and reports what is
    /// still missing
    Retry {
        id: i64,
        /// Stop at the first failure: if a page fails, nothing is stored
        #[arg(long)]
        strict: bool,
    },
    /// Fetches a book's pages again and replaces the book's content in place
    /// with their current content
    Refetch {
        id: i64,
        /// Stop at the first failure: if a page fails, the book is left
        /// unchanged
        #[arg(long)]
        strict: bool,
    },
    /// Serves the library to an AI assistant as a Model Context Protocol
    /// server over stdio, until the client closes the connection
    Mcp,
    /// Shares the library with the ReadKnit browser extension on this
    /// computer. Installs the native messaging host that the browser runs for
    /// the extension. The extension then stores its books in this library
    Share {
        /// The extension's id, as shown in the extension's Settings and on the
        /// browser's extensions page
        #[arg(long = "extension", required = true, value_name = "ID")]
        extensions: Vec<String>,
        /// The browser: chrome, chromium, edge or brave [default: chrome]
        #[arg(long, value_name = "NAME")]
        browser: Option<String>,
        /// The folder the browser reads its native messaging hosts from,
        /// instead of the folder for --browser
        #[arg(long, value_name = "FOLDER", conflicts_with = "browser")]
        into: Option<PathBuf>,
    },
    /// Serves the library to a browser extension over native messaging, until
    /// the browser closes the connection. This is the command that `share`
    /// configures the browser to run
    BrowserHost,
}

#[derive(Args)]
struct Fetch {
    /// The book's pages, in order. With --toc, the single page whose table of
    /// contents lists them
    #[arg(required = true, value_name = "URL")]
    urls: Vec<String>,
    /// Fetch the pages of one of the page's tables of contents, selected by
    /// its number in `rknit toc`
    #[arg(long, value_name = "INDEX")]
    toc: Option<usize>,
    /// A page to exclude (may be given several times)
    #[arg(long, value_name = "URL")]
    exclude: Vec<String>,
    /// Also fetch the same-site pages that the pages link to, into an
    /// appendix
    #[arg(long)]
    follow_links: bool,
    #[command(flatten)]
    details: DetailFlags,
    /// How many pages and images to download at the same time
    #[arg(long, value_name = "N")]
    jobs: Option<NonZeroUsize>,
    /// Stop at the first failure: if a page fails, nothing is stored
    #[arg(long)]
    strict: bool,
    /// Print the new book as JSON instead of only its id
    #[arg(long)]
    json: bool,
}

/// The book details the user specifies. A detail that is not given is
/// unchanged. For a new book, it comes from the book's first page.
#[derive(Args)]
struct DetailFlags {
    /// The book's title
    #[arg(long)]
    title: Option<String>,
    /// The book's author
    #[arg(long)]
    author: Option<String>,
    /// The book's publisher
    #[arg(long)]
    publisher: Option<String>,
    /// What the book is about
    #[arg(long)]
    description: Option<String>,
    /// The book's language code, such as "en" or "nl"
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
    /// The cover of the EPUB: a PNG, JPEG or SVG image
    #[arg(long, value_name = "IMAGE", conflicts_with_all = NOT_EPUB)]
    cover: Option<String>,
    /// Custom CSS for the EPUB, applied on top of the reading app's styles
    #[arg(long, value_name = "FILE", conflicts_with_all = NOT_EPUB)]
    css: Option<String>,
    /// Tokenizer for --chunks: preset id (`heuristic`, `cl100k_base`,
    /// `o200k_base`, `voyage-3`, `bge-small-en-v1.5`, `bge-m3`, ...),
    /// HuggingFace `org/model` repo, or `.tiktoken` / `tokenizer.json` path
    #[arg(long, value_name = "SPEC", conflicts_with_all = NOT_CHUNKS)]
    tokenizer: Option<String>,
    /// Maximum tokens per chunk for --chunks [default: 512]
    #[arg(long, value_name = "N", conflicts_with_all = NOT_CHUNKS)]
    max_tokens: Option<usize>,
    /// Trailing token overlap per section for --chunks [default: 64]
    #[arg(long, value_name = "N", conflicts_with_all = NOT_CHUNKS)]
    overlap_tokens: Option<usize>,
    /// Do not prepend `Book > Section > Heading` context line in --chunks
    #[arg(long, conflicts_with_all = NOT_CHUNKS)]
    no_heading_context: bool,
    /// Do not include image `alt` descriptions in --chunks plain text
    #[arg(long, conflicts_with_all = NOT_CHUNKS)]
    no_image_alt: bool,
}

/// The export format and the output file. Exactly one is given.
#[derive(Args)]
#[group(required = true, multiple = false)]
struct ExportFormat {
    /// Write the book as this EPUB file
    #[arg(long, value_name = "FILE")]
    epub: Option<String>,
    /// Write the book as a .zip of Markdown files
    #[arg(long, value_name = "FILE")]
    markdown: Option<String>,
    /// Write the book as this JSONL file, a line per section
    #[arg(long, value_name = "FILE")]
    jsonl: Option<String>,
    /// Write the book as structure-preserving embedding chunks in this JSONL file
    #[arg(long, value_name = "FILE")]
    chunks: Option<String>,
    /// Write the book as a .zip of an Obsidian / Foam vault
    #[arg(long, value_name = "FILE")]
    obsidian: Option<String>,
    /// Write the book as a TextBundle v2 .textpack archive (Bear, Ulysses, Craft)
    #[arg(long, value_name = "FILE")]
    textpack: Option<String>,
    /// Write the book as a .zip of Logseq outliner pages
    #[arg(long, value_name = "FILE")]
    logseq: Option<String>,
    /// Write the book as Roam Research graph JSON (.roam.json)
    #[arg(long, value_name = "FILE")]
    roam: Option<String>,
    /// Write the book as a Notion Markdown & CSV .zip archive
    #[arg(long, value_name = "FILE")]
    notion: Option<String>,
    /// Write the book as one self-contained HTML file (Google Docs & Confluence)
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
    #[cfg(debug_assertions)]
    let downloader: Arc<dyn Downloader> = Arc::new(Debugging {
        inner: downloader,
        courtesy: rknit_core::web::Courtesy {
            robots: !cli.ignore_robots,
            refusals: !cli.ignore_refusals,
        },
    });
    let Cli { library, command, .. } = cli;
    // The library file the command uses: the one given by --library, otherwise
    // the one the user's clients share.
    let library_path = || match &library {
        Some(path) => Ok(path.clone()),
        None => Library::shared_path(),
    };
    let open = || Library::open(&library_path()?);
    match command {
        Command::Toc { url, pages, json } => {
            let candidates = tables_of_contents(&url, downloader.as_ref())?;
            if json {
                writeln!(out, "{:#}", json!(candidates))?;
                return Ok(());
            }
            if candidates.is_empty() {
                eprintln!("{} proposes no table of contents", url);
            }
            for (candidate, index) in candidates.iter().zip(1..) {
                writeln!(
                    out,
                    "{}. {} ({}, {} pages)",
                    index,
                    candidate.label,
                    candidate.source.name(),
                    candidate.url_count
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
                eprintln!("No section of the library says {}", query);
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
                    "Nothing to change: give --title, --author, --publisher, --description or --lang",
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
        Command::Retry { id, strict } => {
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
            writeln!(out, "The extension reaches {} through {}", library, manifest.display())?;
            Ok(())
        }
        Command::BrowserHost => browser::serve(&library_path()?, &mut std::io::stdin().lock(), out),
        Command::Refetch { id, strict } => {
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

/// Returns the tables of contents found for the page at `url`, best first.
fn tables_of_contents(url: &str, downloader: &dyn Downloader) -> Result<Vec<TocCandidate>> {
    let page = downloader.download_url_content_as_string(url)?;
    Ok(discover_toc(&page, url, downloader))
}

/// Runs a read and reports its progress on stderr. When the read ends, it
/// lists the failures there, whether the read succeeded or not.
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
                    "--toc takes the table of contents of one page: give one url",
                ));
            };
            let mut candidates = tables_of_contents(address, downloader.as_ref())?;
            if index == 0 || index > candidates.len() {
                return Err(Error::new(format!(
                    "{} has no table of contents {}: `rknit toc` lists the {} it has",
                    address,
                    index,
                    candidates.len()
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
    // A book stored before origins were recorded has no source information.
    if let Ok(origin) = Origin::of(&summary.source) {
        lines.push(("From", origin.address));
        lines.push(("Pages", format!("{} ({})", origin.toc_label, origin.toc)));
        lines.extend(origin.excluded.into_iter().map(|url| ("Left out", url)));
        if origin.follow_internal_links {
            lines.push(("Linked pages", "fetched too, into an appendix".to_string()));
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
                "No folder to keep the tokenizer in: the library {} is no file with a folder beside it",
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

/// Writes a book in the format named by an `export` command, using that
/// format's plugin from the plugins built into the command line, and prints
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

    // The command's settings passed to the plugins: the EPUB's CSS and cover,
    // the chunk sizes, and the tokenizer, which is loaded only for chunks.
    let css = match &export.css {
        Some(css) => std::fs::read_to_string(css)
            .map_err(|e| Error::new(format!("Could not read the stylesheet {}: {}", css, e)))?,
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
    let plugin = plugin_named(&plugins, format).ok_or_else(|| Error::new(format!("No plugin writes {}", format)))?;

    let exported = rknit_core::export(&library.document(export.id)?, plugin, &())?;
    let mut output = Disk::at(file);
    output.write("", &exported.bytes)?;
    let rendering = Rendering::at(&output);
    for path in rendering.paths {
        writeln!(out, "{}", path)?;
    }
    Ok(())
}
