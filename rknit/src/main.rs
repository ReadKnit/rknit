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
use rknit_core::web::{DefaultDownloader, Downloader, Origin, Retrying, UrlDesc, WebSource};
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

const LIBRARY_HELP: &str = if cfg!(target_os = "macos") {
    "Path to the SQLite library file. Overrides READKNIT_LIBRARY. Defaults to $HOME/Library/Application Support/org.ahmed.ReadKnitApp/library.sqlite"
} else if cfg!(target_os = "linux") {
    "Path to the SQLite library file. Overrides READKNIT_LIBRARY. Keeps existing libraries. New libraries use readknit/library.sqlite under XDG_DATA_HOME or $HOME/.local/share"
} else {
    "Path to the SQLite library file. Overrides READKNIT_LIBRARY"
};

#[derive(Parser)]
#[command(
    name = "rknit",
    version,
    about = "Save web pages as books in a local library and export them as EPUB, Markdown, JSONL, and more"
)]
struct Cli {
    #[arg(long, global = true, value_name = "FILE", help = LIBRARY_HELP)]
    library: Option<String>,
    #[cfg(debug_assertions)]
    #[arg(
        long,
        global = true,
        help = "Debug builds only: ignore site robots.txt rules when fetching"
    )]
    ignore_robots: bool,
    #[cfg(debug_assertions)]
    #[arg(
        long,
        global = true,
        help = "Debug builds only: ignore Retry-After delays and keep requesting after repeated refusals"
    )]
    ignore_refusals: bool,
    #[command(subcommand)]
    command: Command,
}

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

    fn download_chapter(&self, url: &str) -> Result<(String, String)> {
        self.inner.download_chapter(url)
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
    #[command(about = "List tables of contents for a URL, numbered from 1")]
    Toc {
        #[arg(help = "URL to check for tables of contents")]
        url: String,
        #[cfg(all(unix, feature = "render-probe"))]
        #[arg(long, help = "Render pages in a temporary Chrome or Chromium profile (experimental)")]
        render: bool,
        #[arg(long, help = "Show the page hierarchy under each result in the text output")]
        pages: bool,
        #[arg(long, help = "Output as JSON")]
        json: bool,
    },
    #[command(about = "Fetch pages into a new book and print its ID")]
    Fetch(Fetch),
    #[command(about = "List books in the library, newest first")]
    List {
        #[arg(long, help = "Output as JSON")]
        json: bool,
    },
    #[command(about = "Show a book's metadata, source, missing items, and numbered outline")]
    Show {
        #[arg(help = "Book ID from `rknit list`")]
        id: i64,
        #[arg(long, help = "Output as JSON")]
        json: bool,
    },
    #[command(about = "Find sections matching all search terms, with title matches first")]
    Search {
        #[arg(
            required = true,
            value_name = "WORD",
            help = "Match parts of words regardless of case or accents. Terms shorter than three characters are ignored"
        )]
        words: Vec<String>,
        #[arg(
            long,
            value_name = "N",
            default_value_t = 20,
            help = "Maximum number of matching sections to print"
        )]
        limit: u32,
        #[arg(long, help = "Output as JSON")]
        json: bool,
    },
    #[command(about = "Print one section of a book as Markdown")]
    Read {
        #[arg(help = "Book ID from `rknit list`")]
        id: i64,
        #[arg(help = "Section number from the book's outline (starting at 1)")]
        section: u32,
    },
    #[command(about = "Update only the book metadata fields you specify")]
    Edit {
        #[arg(help = "Book ID from `rknit list`")]
        id: i64,
        #[command(flatten)]
        details: DetailFlags,
    },
    #[command(about = "Delete a book from the library")]
    Delete {
        #[arg(help = "Book ID from `rknit list`")]
        id: i64,
    },
    #[command(about = "Export a book to a file. Choose one format and give its output path")]
    Export(Export),
    #[command(about = "List tokenizer presets and their cache status, or download one with --pull")]
    Tokenizers {
        #[arg(
            long,
            value_name = "SPEC",
            help = "Download and cache a tokenizer by preset ID, Hugging Face org/model, or URL"
        )]
        pull: Option<String>,
        #[arg(long, help = "Output presets as JSON")]
        json: bool,
    },
    #[command(about = "Retry missing pages and images and report what is still missing")]
    Retry {
        #[arg(help = "Book ID from `rknit list`")]
        id: i64,
        #[cfg(all(unix, feature = "render-probe"))]
        #[arg(
            long,
            help = "Render missing pages in a temporary Chrome or Chromium profile (experimental)"
        )]
        render: bool,
        #[arg(long, help = "Stop at the first failed download and save no changes")]
        strict: bool,
    },
    #[command(about = "Replace a book's content with a fresh copy from its original source")]
    Refetch {
        #[arg(help = "Book ID from `rknit list`")]
        id: i64,
        #[cfg(all(unix, feature = "render-probe"))]
        #[arg(long, help = "Render pages in a temporary Chrome or Chromium profile (experimental)")]
        render: bool,
        #[arg(long, help = "Stop at the first failed download and leave the book unchanged")]
        strict: bool,
    },
    #[command(about = "Start a Model Context Protocol (MCP) server over stdio for AI assistants")]
    Mcp {
        #[arg(
            long,
            value_name = "PROFILE",
            conflicts_with = "library",
            help = "Query the first shared Chrome profile or specify its profile ID"
        )]
        chrome: Option<Option<String>>,
    },
    #[command(about = "Install the browser bridge for MCP access on macOS or Linux")]
    Share {
        #[arg(
            long = "extension",
            required = true,
            value_name = "ID",
            help = "Browser extension ID (32 lowercase letters a-p, shown in the extension's Settings and on the browser's extensions page)"
        )]
        extensions: Vec<String>,
        #[arg(
            long,
            value_name = "NAME",
            help = "Target browser: chrome, chromium, edge, or brave [default: chrome]"
        )]
        browser: Option<String>,
        #[arg(
            long,
            value_name = "FOLDER",
            conflicts_with = "browser",
            help = "Install the host manifest in this folder. Cannot be combined with --browser"
        )]
        into: Option<PathBuf>,
    },
    #[command(about = "Relay read requests to the extension. The browser starts this command automatically")]
    BrowserHost,
}

#[derive(Args)]
struct Fetch {
    #[cfg(all(unix, feature = "render-probe"))]
    #[arg(long, help = "Render pages in a temporary Chrome or Chromium profile (experimental)")]
    render: bool,
    #[arg(
        required = true,
        value_name = "URL",
        help = "Page URLs in reading order. With --toc, give only the URL containing the table of contents"
    )]
    urls: Vec<String>,
    #[arg(
        long,
        value_name = "INDEX",
        help = "Choose a table of contents by its number in `rknit toc` (starting at 1)"
    )]
    toc: Option<usize>,
    #[arg(long, value_name = "URL", help = "Exclude a page URL from the book (repeatable)")]
    exclude: Vec<String>,
    #[arg(long, help = "Also fetch linked same-site pages into an appendix")]
    follow_links: bool,
    #[command(flatten)]
    details: DetailFlags,
    #[arg(long, value_name = "N", help = "Maximum number of concurrent downloads")]
    jobs: Option<NonZeroUsize>,
    #[arg(long, help = "Stop at the first failed download and save no changes")]
    strict: bool,
    #[arg(long, help = "Print the new book's summary as JSON instead of only its ID")]
    json: bool,
}

#[derive(Args)]
struct DetailFlags {
    #[arg(long, help = "Book title")]
    title: Option<String>,
    #[arg(long, help = "Book author")]
    author: Option<String>,
    #[arg(long, help = "Book publisher")]
    publisher: Option<String>,
    #[arg(long, help = "Book description")]
    description: Option<String>,
    #[arg(
        long,
        value_name = "CODE",
        help = "BCP 47 language code (for example, \"en\" or \"nl\")"
    )]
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

const NOT_EPUB: [&str; 9] = [
    "markdown", "jsonl", "chunks", "obsidian", "textpack", "logseq", "roam", "notion", "html",
];
const NOT_CHUNKS: [&str; 9] = [
    "epub", "markdown", "jsonl", "obsidian", "textpack", "logseq", "roam", "notion", "html",
];

#[derive(Args)]
struct Export {
    #[arg(help = "Book ID from `rknit list`")]
    id: i64,
    #[command(flatten)]
    format: ExportFormat,
    #[arg(long, value_name = "IMAGE", conflicts_with_all = NOT_EPUB, help = "Cover image file for the EPUB (PNG, JPEG, or SVG)")]
    cover: Option<String>,
    #[arg(long, value_name = "FILE", conflicts_with_all = NOT_EPUB, help = "Custom CSS file for the EPUB, applied on top of ReadKnit's default stylesheet")]
    css: Option<String>,
    #[arg(long, value_name = "SPEC", conflicts_with_all = NOT_CHUNKS, help = "Tokenizer for --chunks. Use a preset from `rknit tokenizers`, a Hugging Face org/model, a URL, or a local .tiktoken or tokenizer.json file")]
    tokenizer: Option<String>,
    #[arg(long, value_name = "N", conflicts_with_all = NOT_CHUNKS, help = "Maximum tokens per chunk for --chunks [default: 512]")]
    max_tokens: Option<usize>,
    #[arg(long, value_name = "N", conflicts_with_all = NOT_CHUNKS, help = "Maximum overlap within a section. Must be less than --max-tokens (default 64 or one less than the chunk size, whichever is smaller)")]
    overlap_tokens: Option<usize>,
    #[arg(long, conflicts_with_all = NOT_CHUNKS, help = "Omit the `Book > Section > Heading` context prefix in --chunks")]
    no_heading_context: bool,
    #[arg(long, conflicts_with_all = NOT_CHUNKS, help = "Omit image `alt` descriptions from --chunks plain text")]
    no_image_alt: bool,
}

#[derive(Args)]
#[group(required = true, multiple = false)]
struct ExportFormat {
    #[arg(long, value_name = "FILE", help = "Export as an EPUB file")]
    epub: Option<String>,
    #[arg(long, value_name = "FILE", help = "Export as a .zip archive of Markdown files")]
    markdown: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        help = "Export as a JSONL file (one JSON record per section)"
    )]
    jsonl: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        help = "Write JSONL with one text chunk per record for embedding"
    )]
    chunks: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        help = "Export as a .zip archive of an Obsidian / Foam vault"
    )]
    obsidian: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        help = "Export as a TextBundle v2 .textpack archive (Bear, Ulysses, Craft)"
    )]
    textpack: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        help = "Export as a .zip archive of Logseq outliner pages"
    )]
    logseq: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        help = "Export as a Roam Research graph JSON file (.roam.json)"
    )]
    roam: Option<String>,
    #[arg(long, value_name = "FILE", help = "Export as a Notion Markdown & CSV .zip archive")]
    notion: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        help = "Export as a single self-contained HTML file (Google Docs & Confluence)"
    )]
    html: Option<String>,
}

impl ExportFormat {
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
    match run(cli, Arc::new(DefaultDownloader), &mut std::io::stdout()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {}", error.cause);
            ExitCode::FAILURE
        }
    }
}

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
    let library_path = || match &library {
        Some(path) => Ok(path.clone()),
        None => Library::shared_path(),
    };
    let open = || Library::open(&library_path()?);
    match command {
        Command::Toc { url, pages, json, .. } => {
            let downloader = Retrying::for_discovery(downloader);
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
        Command::Mcp { chrome } => {
            let source = match chrome {
                Some(id) => mcp::Source::Chrome(id),
                None => mcp::Source::File(library_path()?),
            };
            mcp::serve(source).map_err(Error::new)
        }
        Command::Share {
            extensions,
            browser,
            into,
        } => {
            let folder = match into {
                Some(folder) => folder,
                None => browser::hosts_folder(browser.as_deref().unwrap_or("chrome"))?,
            };
            let manifest = browser::install(&folder, &std::env::current_exe()?, &extensions)?;
            writeln!(out, "Installed native messaging host at {}", manifest.display())?;
            Ok(())
        }
        Command::BrowserHost => browser::serve(),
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

fn fetch_book(fetch: Fetch, library: &mut Library, downloader: Arc<dyn Downloader>, out: &mut dyn Write) -> Result<()> {
    let downloader = Retrying::for_discovery(downloader);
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

fn export_book(
    export: Export,
    library_path: &str,
    library: &Library,
    downloader: &dyn Downloader,
    out: &mut dyn Write,
) -> Result<()> {
    let chunks = build_chunk_config(&export);
    let (format, file) = export.format.asked();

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
