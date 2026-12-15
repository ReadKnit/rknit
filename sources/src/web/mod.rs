//! Web content source. Downloads pages, extracts readable article content into
//! the IR, and downloads referenced images. Page fetching is delegated to a
//! caller-provided `Downloader`, allowing clients to fetch pages using a user
//! session the engine does not have access to.

mod dom;
pub mod html;
mod images;
mod jobs;
mod math;
#[cfg(not(target_arch = "wasm32"))]
mod network;
mod origin;
mod readability;
mod reservation;
mod retry;
pub mod robots;
pub mod sitemap;
pub mod toc_discovery;

#[cfg(not(target_arch = "wasm32"))]
pub use network::check_http_response;
pub use origin::Origin;
pub use retry::Retries;
use retry::Retrying;
use rknit_api::contract::{
    missing_page, page_key, sections_in_order, source_host, visit_inlines, Download, Error, ProgressTracker, Result,
    Source,
};
use rknit_api::ir::{Asset, Attribution, Block, BlockKind, Details, Document, Inline, Missing, MissingKind, Section};
use robots::Robots;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::Duration;

/// A page to fetch along with any nested child pages.
#[derive(Debug, Default, Clone, PartialEq, Deserialize, Serialize)]
pub struct UrlDesc {
    pub url: String,
    /// Section title override; if empty, the page's own title is used.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub sub_urls: Vec<UrlDesc>,
}

/// Transport abstraction used during a fetch: direct HTTP networking, or a
/// client-provided alternative (such as an authenticated web view, browser
/// `fetch`, or local test fixtures).
pub trait Downloader: Send + Sync {
    /// Returns the text at `url` (a web page, feed, or sitemap).
    fn download_url_content_as_string(&self, url: &str) -> Result<String>;

    /// Returns the page text and its final URL for resolving relative links.
    /// Loaders that don't expose redirects use the requested URL.
    fn download_page(&self, url: &str) -> Result<(String, String)> {
        self.download_url_content_as_string(url)
            .map(|html| (html, url.to_owned()))
    }

    /// Downloads a chapter for extraction. HTTP downloaders can check the
    /// content type on GET. Discovery also accepts XML, so uses download_page.
    fn download_html(&self, url: &str) -> Result<String> {
        if !self.is_html_url(url)? {
            return Err(Error::new(format!("{url} is not a web page")));
        }
        self.download_page(url).map(|(html, _)| html)
    }

    /// Optional preflight for downloaders that check the page type separately.
    fn is_html_url(&self, _url: &str) -> Result<bool> {
        Ok(true)
    }

    /// Returns the raw bytes at `url` (for example, an image).
    fn download_url_content(&self, url: &str) -> Result<Vec<u8>>;

    /// Announces the batch of URLs a fetch is about to request. Downloaders
    /// that support concurrency can prefetch them here so each result is ready
    /// when requested—especially in single-threaded WebAssembly environments
    /// where the engine requests URLs sequentially.
    fn will_download(&self, _urls: &[String]) {}

    /// Returns which automated-access policies this downloader honors.
    fn courtesy(&self) -> Courtesy {
        Courtesy::default()
    }

    /// Notifies the downloader not to send further requests to `site` (an
    /// origin) for `wait`, or for the remainder of the fetch when `wait` is
    /// `None`. Downloaders that prefetch via `will_download` should delay or
    /// cancel pending requests for that origin.
    fn hold(&self, _site: &str, _wait: Option<Duration>) {}
}

/// Controls which site-requested automated-access policies a fetch honors.
/// Production clients honor all policies by default; debug builds may disable
/// selected checks.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Courtesy {
    /// Honor the site's `robots.txt` for discovered pages not individually selected by the user (`robots`).
    pub robots: bool,
    /// Honor `Retry-After` delays and stop requesting origins that repeatedly refuse connections (`Retries`).
    pub refusals: bool,
}

impl Default for Courtesy {
    fn default() -> Courtesy {
        Courtesy {
            robots: true,
            refusals: true,
        }
    }
}

/// Fetches over the network, without a session.
#[cfg(not(target_arch = "wasm32"))]
pub struct DefaultDownloader;

#[cfg(not(target_arch = "wasm32"))]
impl Downloader for DefaultDownloader {
    fn download_url_content_as_string(&self, url: &str) -> Result<String> {
        self.download_page(url).map(|(html, _)| html)
    }

    fn download_page(&self, url: &str) -> Result<(String, String)> {
        network::download_page(url)
    }

    fn download_html(&self, url: &str) -> Result<String> {
        network::download_html(url)
    }

    fn is_html_url(&self, url: &str) -> Result<bool> {
        network::is_html_url(url)
    }

    fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
        network::download_url_content(url)
    }
}

/// Returns the same-site pages that `blocks`, read from `page_url`, link
/// to. Each page appears once, without the fragment of the link. The page
/// itself and files that are not web pages are skipped, because they add
/// nothing to read.
fn referenced_urls(blocks: &[Block], page_url: &str) -> Vec<UrlDesc> {
    let Some(page) = toc_discovery::Page::new(page_url) else {
        return vec![];
    };
    let mut seen = HashSet::new();
    let mut urls = vec![];
    visit_inlines(blocks, &mut |inline| {
        if let Inline::Link { href, .. } = inline {
            let address = page
                .chapter_address(href)
                .filter(|address| *address != page.own_address && seen.insert(address.clone()));
            if let Some(address) = address {
                urls.push(UrlDesc {
                    url: address,
                    ..Default::default()
                });
            }
        }
    });
    urls
}

/// Fetches the pages listed in `urls`, with each entry's `sub_urls` nested as
/// child sections. When `follow_internal_links` is enabled, same-site pages
/// linked from those sections are also fetched into an appendix.
///
/// Transient download failures are retried according to `retries`. Any
/// requested page in `urls` that still fails is kept as an empty placeholder
/// section and recorded in the document's `missing` list so it can be retried
/// later via `Source::read_missing`. Images that fail transiently are recorded
/// the same way and remain remote references until retried.
pub struct WebSource {
    pub urls: Vec<UrlDesc>,
    pub follow_internal_links: bool,
    /// Maximum number of concurrent page or image downloads.
    pub jobs: usize,
    pub downloader: Arc<dyn Downloader>,
    pub retries: Retries,
}

impl WebSource {
    /// Creates a `WebSource` for `urls` using `downloader` with default
    /// settings: only the specified pages, 4 concurrent downloads, and
    /// `Retries::default()`. Pass an empty `urls` list when constructing a
    /// source solely to call `Source::read_missing`.
    pub fn new(urls: Vec<UrlDesc>, downloader: Arc<dyn Downloader>) -> WebSource {
        WebSource {
            urls,
            follow_internal_links: false,
            jobs: 4,
            downloader,
            retries: Retries::default(),
        }
    }

    fn fetch<'a>(&self, progress: &'a Arc<dyn ProgressTracker>) -> Fetch<'a> {
        Fetch {
            downloader: Arc::new(Retrying::new(self.downloader.clone(), self.retries)),
            jobs: self.jobs,
            progress,
            visited: HashMap::new(),
            first_name: None,
            downloaded: HashMap::new(),
            assets: vec![],
            missing: vec![],
        }
    }
}

/// Returns the document details that the first page proposes: its title is
/// the page's name (`name`, or its section's title when it has no name),
/// with the page's description and language, its host as the publisher, and
/// its author. The publisher is the author when the page names none.
fn proposed_details(first: Option<&Section>, name: &str) -> Details {
    let Some(first) = first else {
        return Details::default();
    };
    let attribution = &first.attribution;
    let publisher = source_host(first).unwrap_or_default();
    // A page named "Name - Name": the page and its site have the same name.
    let title = match name.split_once(" - ") {
        Some((page, site)) if page == site => page,
        _ => name,
    };
    Details {
        title: if title.is_empty() {
            first.title.clone()
        } else {
            title.to_string()
        },
        author: if attribution.author.is_empty() {
            publisher.clone()
        } else {
            attribution.author.clone()
        },
        publisher,
        description: attribution.description.clone(),
        lang_code: attribution.language.clone(),
    }
}

impl Source for WebSource {
    /// Offers the tracker the document as read so far while the requested
    /// pages arrive. The linked pages and the images are added only when the
    /// read is done.
    fn read(&self, progress: &Arc<dyn ProgressTracker>) -> Result<Document> {
        let mut fetch = self.fetch(progress);
        let mut sections = fetch.sections(&self.urls, FailedPages::Kept, true)?;
        if self.follow_internal_links {
            fetch.referenced_pages_into(&mut sections)?;
        }
        let mut document = fetch.into_document(sections);
        document.reserved = reservation::reservations(&self.urls, self.downloader.as_ref());
        Ok(document)
    }

    /// Reads each missing page, with its images, into the empty section that
    /// holds its position, then reads each missing image. A page that fails
    /// again stays missing regardless of the error; an image stays missing
    /// only when it fails with a transient error.
    fn read_missing(&self, document: &mut Document, progress: &Arc<dyn ProgressTracker>) -> Result<()> {
        let missing = std::mem::take(&mut document.missing);
        let mut fetch = self.fetch(progress);
        // An image downloaded now is added once to the document's existing assets.
        fetch.assets = std::mem::take(&mut document.assets);

        let pages: Vec<UrlDesc> = missing
            .iter()
            .filter(|item| item.kind == MissingKind::Page)
            .map(|item| UrlDesc {
                url: item.address.clone(),
                ..Default::default()
            })
            .collect();
        if !pages.is_empty() {
            let mut read = fetch.download_pages(&pages, FailedPages::Kept, &|_| {})?;
            let mut filled = HashSet::new();
            fill_pages(&mut document.sections, &mut read, &mut fetch.missing, &mut filled);
            fetch.images_of(&mut document.sections, None, Some(&filled))?;
        }
        let images: HashSet<String> = missing
            .iter()
            .filter(|item| item.kind == MissingKind::Image)
            .map(|item| item.address.clone())
            .collect();
        if !images.is_empty() {
            fetch.images_of(&mut document.sections, Some(&images), None)?;
        }
        document.assets = fetch.assets;
        document.missing = fetch.missing;
        Ok(())
    }
}

/// Fills the empty sections of the pages that `read` now contains, and adds
/// each one's address to `filled`. A page that failed again stays missing.
fn fill_pages(
    sections: &mut [Section],
    read: &mut ReadPages,
    missing: &mut Vec<Missing>,
    filled: &mut HashSet<String>,
) {
    for section in sections {
        let address = section.attribution.source.clone();
        if let Some(ReadPage { section: page, .. }) = read.pages.remove(&address) {
            section.blocks = page.blocks;
            section.attribution = page.attribution;
            // Preserve a user-supplied title; only replace empty or placeholder-URL titles.
            if section.title == address || section.title.is_empty() {
                section.title = page.title;
            }
            filled.insert(section.attribution.source.clone());
        } else if let Some(item) = read.missing.remove(&address) {
            missing.push(item);
        }
        fill_pages(&mut section.sections, read, missing, filled);
    }
}

/// Collects the blocks of each section and of its nested sections. With
/// `pages`, only the sections of those pages are included.
fn blocks_of<'a>(sections: &'a mut [Section], pages: Option<&HashSet<String>>, into: &mut Vec<&'a mut [Block]>) {
    for section in sections {
        if pages.is_none_or(|pages| pages.contains(&section.attribution.source)) {
            into.push(&mut section.blocks);
        }
        blocks_of(&mut section.sections, pages, into);
    }
}

/// Placeholder reason recorded for pages not yet fetched in an incremental
/// `read_so_far` snapshot. Retained if the fetch stops early.
const NOT_READ_YET: &str = "The fetch stopped before reading it";

/// A fetched and extracted page.
#[derive(Clone)]
struct ReadPage {
    section: Section,
    /// Same-site pages linked from this page's content.
    links: Vec<UrlDesc>,
    /// The document `<title>` text (`readability::Page::name`).
    name: String,
}

/// Fetched pages and recorded missing-page entries, keyed by URL.
struct ReadPages {
    pages: HashMap<String, ReadPage>,
    missing: HashMap<String, Missing>,
}

/// Policy for keeping failed pages as empty placeholder sections in the
/// document's `missing` list.
#[derive(Debug, Clone, Copy, PartialEq)]
enum FailedPages {
    /// Keep every failed page regardless of error kind (used for user-requested pages).
    Kept,
    /// Keep only transient failures (used for automatically followed internal links).
    KeptWhenTransient,
}

/// Result of downloading a single page.
enum PageDownload {
    Read(String, Box<ReadPage>),
    Missing(Missing),
    /// Fetch aborted by the tracker (cancelled or stopped on failure).
    Stop(Error),
}

/// In-progress web fetch state.
struct Fetch<'a> {
    downloader: Arc<dyn Downloader>,
    jobs: usize,
    progress: &'a Arc<dyn ProgressTracker>,
    /// Pages fetched so far (keyed by fragment-free URL), mapped to their
    /// outbound same-site links.
    visited: HashMap<String, Vec<UrlDesc>>,
    /// The `<title>` text of the first successfully fetched page.
    first_name: Option<String>,
    /// Asset paths of images already downloaded, keyed by source URL.
    downloaded: HashMap<String, String>,
    assets: Vec<Asset>,
    missing: Vec<Missing>,
}

impl<'a> Fetch<'a> {
    /// Downloads images referenced by `sections` (recursively) in one batch.
    /// Restricts downloads to `only` image URLs and/or `pages` source URLs
    /// when specified.
    fn images_of(
        &mut self,
        sections: &mut [Section],
        only: Option<&HashSet<String>>,
        pages: Option<&HashSet<String>>,
    ) -> Result<()> {
        let mut shown = vec![];
        blocks_of(sections, pages, &mut shown);
        images::download_images(
            &mut shown,
            only,
            &mut self.downloaded,
            &mut self.assets,
            &mut self.missing,
            self.jobs,
            &self.downloader,
            self.progress,
        )
    }

    /// Returns the sections of the pages named by `urls` that are not fetched
    /// yet, in order and nested as `urls` nests them, with their images. All
    /// pages download in one batch, and all their images in a second batch
    /// after it. A failed page is kept as an empty section, to be retried,
    /// according to `failed`. With `so_far`, the tracker is offered the
    /// document as read so far while the pages arrive, with these pages as
    /// the document's pages.
    fn sections(&mut self, urls: &[UrlDesc], failed: FailedPages, so_far: bool) -> Result<Vec<Section>> {
        let mut read = if so_far {
            self.download_pages(urls, failed, &|read| self.offer_so_far(urls, read))?
        } else {
            self.download_pages(urls, failed, &|_| {})?
        };
        let mut sections = self.placed(urls, &mut read);
        self.images_of(&mut sections, None, None)?;
        Ok(sections)
    }

    /// Offers the tracker the document as read so far. The pages named by
    /// `urls` are its pages and `read` holds those that have arrived. Each
    /// page that was read is in its position, and each page that failed or is
    /// not read yet is an empty section listed as missing. Nothing is offered
    /// until the first readable page has been read, because that page
    /// determines the document's details (unless every requested page fails,
    /// in which case an all-placeholder document is offered once all have
    /// failed).
    fn offer_so_far(&self, urls: &[UrlDesc], read: &ReadPages) {
        fn in_order<'u>(urls: &'u [UrlDesc], into: &mut Vec<&'u UrlDesc>) {
            for url_desc in urls {
                into.push(url_desc);
                in_order(&url_desc.sub_urls, into);
            }
        }
        let mut pages = vec![];
        in_order(urls, &mut pages);
        if let Some(first) = pages.iter().find(|url_desc| !read.missing.contains_key(&url_desc.url)) {
            if !read.pages.contains_key(&first.url) {
                return;
            }
        }
        self.progress.read_so_far(&|| {
            let mut so_far = ReadPages {
                pages: read.pages.clone(),
                missing: read.missing.clone(),
            };
            for url_desc in &pages {
                if !so_far.pages.contains_key(&url_desc.url) && !so_far.missing.contains_key(&url_desc.url) {
                    so_far.missing.insert(
                        url_desc.url.clone(),
                        Missing {
                            address: url_desc.url.clone(),
                            kind: MissingKind::Page,
                            reason: NOT_READ_YET.to_string(),
                        },
                    );
                }
            }
            let mut fetch = Fetch {
                downloader: self.downloader.clone(),
                jobs: self.jobs,
                progress: self.progress,
                visited: self.visited.clone(),
                first_name: self.first_name.clone(),
                downloaded: HashMap::new(),
                assets: vec![],
                missing: self.missing.clone(),
            };
            let sections = fetch.placed(urls, &mut so_far);
            fetch.into_document(sections)
        });
    }

    /// Builds the document from `sections`, with the fetch's images and
    /// missing items. Its details come from the first page that was read. A
    /// page that could not be read, kept as a placeholder, provides none.
    fn into_document(self, sections: Vec<Section>) -> Document {
        let mut document = Document {
            sections,
            assets: self.assets,
            missing: self.missing,
            ..Default::default()
        };
        let first = sections_in_order(&document)
            .into_iter()
            .find(|section| missing_page(&document, section).is_none());
        document.details = proposed_details(first, self.first_name.as_deref().unwrap_or_default());
        document
    }

    /// Returns the pages in `read` as sections, nested as `urls` nests them.
    /// A page is placed once, at its first position. The pages nested under a
    /// page that is not placed (it was omitted after failing, or the book
    /// already has it) take its position.
    fn placed(&mut self, urls: &[UrlDesc], read: &mut ReadPages) -> Vec<Section> {
        let mut sections = vec![];
        for url_desc in urls {
            let key = page_key(url_desc.url.as_str());
            let section = if self.visited.contains_key(&key) {
                None
            } else if let Some(page) = read.pages.remove(&url_desc.url) {
                if self.first_name.is_none() {
                    self.first_name = Some(page.name);
                }
                self.visited.insert(key, page.links);
                Some(page.section)
            } else if let Some(missing) = read.missing.remove(&url_desc.url) {
                self.visited.insert(key, vec![]);
                self.missing.push(missing);
                Some(Section {
                    title: if url_desc.title.is_empty() {
                        url_desc.url.clone()
                    } else {
                        url_desc.title.clone()
                    },
                    attribution: Attribution {
                        source: url_desc.url.clone(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
            } else {
                None
            };
            let mut under = self.placed(&url_desc.sub_urls, read);
            match section {
                Some(mut section) => {
                    section.sections = under;
                    sections.push(section);
                }
                None => sections.append(&mut under),
            }
        }
        sections
    }

    /// Concurrently downloads all unvisited pages in `urls` (including nested
    /// `sub_urls`) and parses each into a section plus its outbound same-site
    /// links. Notifies the progress tracker of the total count upfront and of
    /// each success or failure as it completes; non-HTML URLs fail like page
    /// errors, and failed pages are recorded as missing according to `failed`.
    /// Invokes `told` after each page completes, and aborts immediately if the
    /// tracker cancels the fetch.
    fn download_pages(&self, urls: &[UrlDesc], failed: FailedPages, told: &dyn Fn(&ReadPages)) -> Result<ReadPages> {
        fn not_fetched(
            urls: &[UrlDesc],
            visited: &HashMap<String, Vec<UrlDesc>>,
            scheduled: &mut HashSet<String>,
            into: &mut Vec<UrlDesc>,
        ) {
            for url_desc in urls {
                let key = page_key(url_desc.url.as_str());
                if !visited.contains_key(&key) && scheduled.insert(key) {
                    into.push(UrlDesc {
                        url: url_desc.url.clone(),
                        title: url_desc.title.clone(),
                        sub_urls: vec![],
                    });
                }
                not_fetched(&url_desc.sub_urls, visited, scheduled, into);
            }
        }
        let mut to_download = vec![];
        not_fetched(urls, &self.visited, &mut HashSet::new(), &mut to_download);
        if !to_download.is_empty() {
            self.progress
                .will_download_pages(u16::try_from(to_download.len()).unwrap_or(u16::MAX));
            self.downloader.will_download(
                &to_download
                    .iter()
                    .map(|url_desc| url_desc.url.clone())
                    .collect::<Vec<_>>(),
            );
        }

        let mut read = ReadPages {
            pages: HashMap::new(),
            missing: HashMap::new(),
        };
        let take = |download: PageDownload, read: &mut ReadPages| {
            match download {
                PageDownload::Read(url, page) => {
                    read.pages.insert(url, *page);
                }
                PageDownload::Missing(missing) => {
                    read.missing.insert(missing.address.clone(), missing);
                }
                PageDownload::Stop(error) => return Err(error),
            }
            told(read);
            Ok(())
        };
        let (sender, receiver) = channel();
        let pool = jobs::Jobs::new(self.jobs);
        let stop = Arc::new(AtomicBool::new(false));
        for url_desc in to_download {
            let sender = sender.clone();
            let stop = stop.clone();
            let downloader = self.downloader.clone();
            let progress = self.progress.clone();
            pool.run(move || {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                if progress.is_cancelled() {
                    stop.store(true, Ordering::Relaxed);
                    let _ = sender.send(PageDownload::Stop(Error::cancelled()));
                    return;
                }
                let download = Download {
                    url: url_desc.url.as_str(),
                    media_type: Download::PAGE,
                };
                match read_page(&url_desc, downloader.as_ref()) {
                    Ok(page) => {
                        // The tracker is notified as each page is read, while the others download.
                        progress.did_download(download);
                        let _ = sender.send(PageDownload::Read(url_desc.url, Box::new(page)));
                    }
                    Err(error) => {
                        if error.is_transient() || failed == FailedPages::Kept {
                            let _ = sender.send(PageDownload::Missing(Missing {
                                address: url_desc.url.clone(),
                                kind: MissingKind::Page,
                                reason: error.cause.clone(),
                            }));
                        }
                        if progress.did_fail(download, error.clone()).is_err() {
                            stop.store(true, Ordering::Relaxed);
                            let _ = sender.send(PageDownload::Stop(error));
                        }
                    }
                }
            });
            // Where the pages are read one at a time inside the call (on wasm),
            // each page is collected as soon as it is read.
            while let Ok(download) = receiver.try_recv() {
                take(download, &mut read)?;
            }
        }
        // The receiver ends once every download has dropped its sender.
        drop(sender);
        for download in receiver {
            take(download, &mut read)?;
        }
        Ok(read)
    }

    /// Fetches same-site pages linked from `sections` in reading order and
    /// appends them under a "Referenced Links" appendix section.
    fn referenced_pages_into(&mut self, sections: &mut Vec<Section>) -> Result<()> {
        fn sources_of(sections: &[Section], into: &mut Vec<String>) {
            for section in sections {
                into.push(page_key(&section.attribution.source));
                sources_of(&section.sections, into);
            }
        }
        let mut sources = vec![];
        sources_of(sections, &mut sources);
        // A page is requested once, and not when the book already has it.
        let mut asked = HashSet::new();
        let links: Vec<UrlDesc> = sources
            .iter()
            .filter_map(|source| self.visited.get(source.as_str()))
            .flatten()
            .filter(|link| !self.visited.contains_key(link.url.as_str()) && asked.insert(link.url.clone()))
            .cloned()
            .collect();
        // No one chose these pages. Each is fetched only if its site's
        // robots.txt allows automated clients to fetch it.
        let mut robots: HashMap<String, Robots> = HashMap::new();
        let links: Vec<UrlDesc> = links
            .into_iter()
            .filter(|link| {
                let site = url::Url::parse(&link.url)
                    .map(|url| url.origin().ascii_serialization())
                    .unwrap_or_default();
                robots
                    .entry(site)
                    .or_insert_with(|| Robots::of(&link.url, self.downloader.as_ref()))
                    .allows(&link.url)
            })
            .collect();
        let referenced = self.sections(&links, FailedPages::KeptWhenTransient, false)?;
        if !referenced.is_empty() {
            sections.push(referenced_links_appendix(referenced));
        }
        Ok(())
    }
}

/// Downloads a single page and extracts its readable content into a section
/// along with outbound same-site links. Returns an error if the URL is not an
/// HTML page or yields no readable content.
fn read_page(url_desc: &UrlDesc, downloader: &dyn Downloader) -> Result<ReadPage> {
    let html = downloader.download_html(&url_desc.url)?;
    let page = readability::readable_page(html.as_str(), url_desc);
    let blocks = page
        .content
        .as_ref()
        .map(|content| html::read_blocks(content, url_desc.url.as_str(), &HashSet::new()))
        .unwrap_or_default();
    if blocks.is_empty() {
        return Err(Error::new("No readable content was found on the page"));
    }
    let links = referenced_urls(&blocks, url_desc.url.as_str());
    let section = Section {
        title: page.title,
        attribution: Attribution {
            source: url_desc.url.clone(),
            author: page.by_line,
            site: page.site,
            published: page.published,
            description: page.description,
            language: page.language,
        },
        blocks,
        sections: vec![],
    };
    Ok(ReadPage {
        section,
        links,
        name: page.name,
    })
}

/// Builds the section that contains the pages the book's own sections link
/// to. Its content lists them, linked by their addresses like any other
/// link between sections.
fn referenced_links_appendix(referenced: Vec<Section>) -> Section {
    let items = referenced
        .iter()
        .map(|section| {
            vec![Block::paragraph(vec![Inline::Link {
                href: section.attribution.source.clone(),
                content: vec![Inline::text(section.title.clone())],
            }])]
        })
        .collect();
    Section {
        title: "Appendix: Referenced Links".to_string(),
        attribution: Attribution::default(),
        blocks: vec![
            Block::paragraph(vec![Inline::text(
                "These pages are linked from the chapters of this book.",
            )]),
            Block::new(BlockKind::List {
                ordered: false,
                start: 1,
                items,
            }),
        ],
        sections: referenced,
    }
}

#[cfg(test)]
mod tests {
    use super::dom::parse_html_document;
    use super::*;
    use rknit_api::contract::has_no_page;

    /// Returns the pages that the links of `div`, read from `page`, point to.
    fn referenced(div: &str, page: &str) -> Vec<String> {
        let doc = parse_html_document(div);
        let blocks = html::read_blocks(doc.select_first("div").unwrap().as_node(), page, &HashSet::new());
        referenced_urls(&blocks, page).into_iter().map(|u| u.url).collect()
    }

    #[test]
    fn a_page_links_to_the_pages_of_its_site() {
        let urls = referenced(
            r##"<div><a href="/a">A</a><a href="b/c">B</a><a href="http://other.com/x">C</a><a href="mailto:me@example.com">D</a></div>"##,
            "http://example.com/dir/page.html",
        );
        assert_eq!(urls, ["http://example.com/a", "http://example.com/dir/b/c"]);
    }

    #[test]
    fn a_page_links_to_each_page_once_without_the_places_in_it() {
        let urls = referenced(
            r##"<div><a href="#here">Here</a><a href="page.html#there">There</a><a href="page.html">Itself</a>
            <a href="guide.html#setup">Setup</a><a href="guide.html#run">Run</a><a href="guide.html">Guide</a></div>"##,
            "http://example.com/dir/page.html",
        );
        assert_eq!(urls, ["http://example.com/dir/guide.html"]);
    }

    #[test]
    fn a_page_does_not_link_to_files_that_are_no_web_page() {
        let urls = referenced(
            r##"<div><a href="paper.pdf">Paper</a><a href="/code.tar.gz">Code</a><a href="figure.PNG">Figure</a>
            <a href="feed.xml">Feed</a><a href="next.html">Next</a><a href="/docs/">Docs</a></div>"##,
            "http://example.com/dir/page.html",
        );
        assert_eq!(urls, ["http://example.com/dir/next.html", "http://example.com/docs/"]);
    }

    /// Serves pages from a map, and records the page counts it is notified of.
    struct LinkedSite {
        pages: HashMap<&'static str, String>,
        told: std::sync::Mutex<Vec<u16>>,
    }

    impl Downloader for LinkedSite {
        fn download_url_content_as_string(&self, url: &str) -> Result<String> {
            self.pages
                .get(url)
                .cloned()
                .ok_or_else(|| rknit_api::contract::Error::new(format!("No page {}", url)))
        }

        fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
            Err(rknit_api::contract::Error::new(format!("No file {}", url)))
        }
    }

    impl ProgressTracker for LinkedSite {
        fn did_download(&self, _download: Download) {}
        fn did_fail(&self, _download: Download, error: rknit_api::contract::Error) -> Result<()> {
            Err(error)
        }
        fn will_download_pages(&self, number_of_links: u16) {
            self.told.lock().unwrap().push(number_of_links);
        }
        fn will_download_images(&self, _number_of_images: u16) {}
    }

    #[test]
    fn a_read_proposes_what_its_first_page_says_the_document_is() {
        let page = |title: &str| {
            format!(
                r#"<html lang="nl"><head><title>{title}</title><meta name="description" content="What it is about."></head>
                <body><article><h1>Chapter One</h1>
                <p>This paragraph is long enough, with commas, for the page to be read as an article, which it is.</p>
                </article></body></html>"#
            )
        };
        let proposed = |title: &str| {
            let site = Arc::new(LinkedSite {
                pages: HashMap::from([("http://example.com/one", page(title))]),
                told: Default::default(),
            });
            let urls = vec![UrlDesc {
                url: "http://example.com/one".to_string(),
                ..Default::default()
            }];
            let observer: Arc<dyn ProgressTracker> = site.clone();
            WebSource::new(urls, site).read(&observer).unwrap().details
        };
        let details = proposed("Chapter One - The Guide");
        assert_eq!(details.title, "Chapter One - The Guide");
        assert_eq!(
            (details.publisher.as_str(), details.author.as_str()),
            ("example.com", "example.com")
        );
        assert_eq!(
            (details.description.as_str(), details.lang_code.as_str()),
            ("What it is about.", "nl")
        );
        // The page and its site have the same name.
        assert_eq!(proposed("The Guide - The Guide").title, "The Guide");
    }

    #[test]
    fn the_appendix_asks_once_for_each_page_the_book_does_not_have() {
        let page = |title: &str, links: &str| {
            format!(
                r#"<html><head><title>{title}</title></head><body><article><h1>{title}</h1>
                <p>This paragraph is long enough, with commas, for the page to be read as an article, which it is: {links}</p>
                </article></body></html>"#
            )
        };
        // Each chapter links to the other, and both link to the same page with different fragments.
        let site = Arc::new(LinkedSite {
            pages: HashMap::from([
                (
                    "http://example.com/one",
                    page("One", r#"<a href="/two#end">Two</a>, <a href="/three#a">Three</a>."#),
                ),
                (
                    "http://example.com/two",
                    page(
                        "Two",
                        r#"<a href="/one">One</a>, <a href="/three#b">Three</a>, <a href="/three">again</a>."#,
                    ),
                ),
                ("http://example.com/three", page("Three", "nothing more.")),
            ]),
            told: Default::default(),
        });
        let source = WebSource {
            urls: ["http://example.com/one", "http://example.com/two"]
                .map(|url| UrlDesc {
                    url: url.to_string(),
                    ..Default::default()
                })
                .to_vec(),
            follow_internal_links: true,
            jobs: 2,
            downloader: site.clone(),
            retries: Retries::default(),
        };
        let observer: Arc<dyn ProgressTracker> = site.clone();
        let document = source.read(&observer).unwrap();
        let appendix = document.sections.last().unwrap();
        let sources: Vec<&str> = appendix
            .sections
            .iter()
            .map(|s| s.attribution.source.as_str())
            .collect();
        assert_eq!(sources, ["http://example.com/three"]);
        // The two requested pages, then the one page they link to.
        assert_eq!(*site.told.lock().unwrap(), [2, 1]);
    }

    /// Serves the same page for every address.
    struct OnePage(&'static str);

    impl Downloader for OnePage {
        fn download_url_content_as_string(&self, _url: &str) -> Result<String> {
            Ok(self.0.to_string())
        }

        fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
            Err(rknit_api::contract::Error::new(format!("No file {}", url)))
        }
    }

    #[test]
    fn a_section_is_attributed_with_what_its_page_states() {
        let page = r#"<html lang="en"><head><title>The Article</title>
            <meta property="og:site_name" content="Example Site">
            <script type="application/ld+json">{"@context": "http://schema.org", "@type": "Article",
              "headline": "The Article", "datePublished": "2019-09-02T12:59:44Z",
              "author": {"@type": "Person", "name": "Rui Peres"},
              "description": "What the article is about,
over two lines"}</script></head>
            <body><article><h1>The Article</h1>
            <div class="author">By Rui Peres · Sep 2 2019 · Article (30 mins) · Advanced</div>
            <p>This paragraph is long enough, with commas, for the page to be read as an article, which it is.</p>
            <p>This paragraph is long enough, with commas, for the page to be read as an article, which it is.</p>
            </article></body></html>"#;
        let source = WebSource {
            urls: vec![UrlDesc {
                url: "https://example.com/article".to_string(),
                ..Default::default()
            }],
            follow_internal_links: false,
            jobs: 1,
            downloader: Arc::new(OnePage(page)),
            retries: Retries::default(),
        };
        let progress: Arc<dyn ProgressTracker> = Arc::new(rknit_api::contract::NullTracker {});
        let document = source.read(&progress).unwrap();
        let attribution = &document.sections[0].attribution;
        assert_eq!(attribution.author, "Rui Peres");
        assert_eq!(attribution.published, "2019-09-02T12:59:44Z");
        assert_eq!(attribution.site, "Example Site");
        assert_eq!(attribution.description, "What the article is about, over two lines");
        assert_eq!(attribution.language, "en");
        // The document proposes the details its first page states about itself.
        assert_eq!(
            (
                document.details.title.as_str(),
                document.details.description.as_str(),
                document.details.lang_code.as_str()
            ),
            ("The Article", "What the article is about, over two lines", "en")
        );
    }

    /// Serves a page that shows one image at every address except `/gone`. It
    /// records, in order, the announcements and requests it receives and the
    /// read's progress notifications.
    struct Recording(std::sync::Mutex<Vec<String>>);

    impl Recording {
        fn note(&self, note: String) {
            self.0.lock().unwrap().push(note);
        }
    }

    impl Downloader for Recording {
        fn download_url_content_as_string(&self, url: &str) -> Result<String> {
            self.note(format!("page {}", url));
            if url.ends_with("/gone") {
                return Err(rknit_api::contract::Error::with_details(
                    format!("No page {}", url),
                    rknit_api::contract::ErrorCode::ContentNotFound,
                ));
            }
            Ok(format!(
                r#"<html><body><article><h1>{url}</h1>
                <p>This paragraph is long enough, with commas, for the page to be read as an article, which it is.</p>
                <img src="{url}.png" alt="Figure">
                <p>This paragraph is long enough, with commas, for the page to be read as an article, which it is.</p>
                </article></body></html>"#
            ))
        }

        fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
            self.note(format!("file {}", url));
            Err(rknit_api::contract::Error::new(format!("No file {}", url)))
        }

        fn will_download(&self, urls: &[String]) {
            self.note(format!("will {}", urls.join(" ")));
        }
    }

    impl ProgressTracker for Recording {
        fn did_download(&self, download: Download) {
            let Download { url, .. } = download;
            self.note(format!("read {}", url));
        }
        fn did_fail(&self, download: Download, _error: rknit_api::contract::Error) -> Result<()> {
            let Download { url, .. } = download;
            self.note(format!("failed {}", url));
            Ok(())
        }
        fn will_download_pages(&self, count: u16) {
            self.note(format!("pages {}", count));
        }
        fn will_download_images(&self, count: u16) {
            self.note(format!("images {}", count));
        }
    }

    #[test]
    fn each_page_is_told_as_it_is_read_and_the_images_of_all_come_after_them() {
        let recording = Arc::new(Recording(std::sync::Mutex::new(vec![])));
        let source = WebSource {
            urls: ["https://site.com/a", "https://site.com/b"]
                .map(|url| UrlDesc {
                    url: url.to_string(),
                    ..Default::default()
                })
                .to_vec(),
            follow_internal_links: false,
            jobs: 1,
            downloader: recording.clone(),
            retries: Retries::default(),
        };
        let progress: Arc<dyn ProgressTracker> = recording.clone();
        source.read(&progress).unwrap();
        assert_eq!(
            *recording.0.lock().unwrap(),
            [
                // The tracker and the downloader are notified of what the read will
                // request before it requests it.
                "pages 2",
                "will https://site.com/a https://site.com/b",
                "page https://site.com/a",
                "read https://site.com/a",
                "page https://site.com/b",
                "read https://site.com/b",
                "images 2",
                "will https://site.com/a.png https://site.com/b.png",
                "file https://site.com/a.png",
                "failed https://site.com/a.png",
                "file https://site.com/b.png",
                "failed https://site.com/b.png",
                // The site's AI-use reservations, read after its pages.
                "page https://site.com/robots.txt",
                "page https://site.com/.well-known/tdmrep.json",
            ]
        );
    }

    /// Tracks a read, and collects the document as read so far each time it is offered.
    struct TakesSoFar(std::sync::Mutex<Vec<Document>>);

    impl ProgressTracker for TakesSoFar {
        fn did_download(&self, _download: Download) {}
        fn did_fail(&self, _download: Download, _error: rknit_api::contract::Error) -> Result<()> {
            Ok(())
        }
        fn will_download_pages(&self, _count: u16) {}
        fn will_download_images(&self, _count: u16) {}
        fn read_so_far(&self, so_far: &dyn Fn() -> Document) {
            self.0.lock().unwrap().push(so_far());
        }
    }

    #[test]
    fn the_document_as_read_so_far_is_offered_as_its_pages_come_once_its_first_readable_page_is_in() {
        let page = |path: &str, under: &[&str]| UrlDesc {
            url: format!("https://site.com/{}", path),
            sub_urls: under
                .iter()
                .map(|path| UrlDesc {
                    url: format!("https://site.com/{}", path),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let source = WebSource {
            urls: vec![page("gone", &[]), page("a", &["a/1"]), page("b", &[])],
            follow_internal_links: false,
            jobs: 1,
            downloader: Arc::new(Recording(std::sync::Mutex::new(vec![]))),
            retries: Retries::default(),
        };
        let taking = Arc::new(TakesSoFar(std::sync::Mutex::new(vec![])));
        let progress: Arc<dyn ProgressTracker> = taking.clone();
        let read = source.read(&progress).unwrap();
        let so_far = taking.0.lock().unwrap();
        let missing = |document: &Document| {
            document
                .missing
                .iter()
                .map(|item| {
                    (
                        item.address.trim_start_matches("https://site.com/").to_string(),
                        item.reason.clone(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let gone = ("gone".to_string(), "No page https://site.com/gone".to_string());
        let not_yet = |path: &str| (path.to_string(), NOT_READ_YET.to_string());
        // Nothing is offered while the first page has failed and the next is not
        // read: that page determines the document's details. Then one document
        // is offered as each page arrives.
        assert_eq!(so_far.len(), 3);
        assert_eq!(missing(&so_far[0]), [gone.clone(), not_yet("a/1"), not_yet("b")]);
        assert_eq!(missing(&so_far[1]), [gone.clone(), not_yet("b")]);
        assert_eq!(missing(&so_far[2]), [gone]);
        for document in so_far.iter() {
            // Every page is in its position, the details are already final, and
            // there is no image yet: the content displays the images from the web.
            let sources: Vec<_> = sections_in_order(document)
                .iter()
                .map(|section| section.attribution.source.clone())
                .collect();
            assert_eq!(
                sources,
                ["gone", "a", "a/1", "b"].map(|path| format!("https://site.com/{}", path))
            );
            assert_eq!(document.details, read.details);
            assert!(document.assets.is_empty());
        }
        // The last one has every page as the read returns them. Their images
        // (which fail here) belong only to the read's result.
        assert_eq!(so_far[2].sections, read.sections);
    }

    /// Tracks a read, and stops it at the first failed image.
    struct StopsAtAnImage;

    impl ProgressTracker for StopsAtAnImage {
        fn did_download(&self, _download: Download) {}
        fn did_fail(&self, download: Download, error: rknit_api::contract::Error) -> Result<()> {
            if download.is_page() {
                Ok(())
            } else {
                Err(error)
            }
        }
        fn will_download_pages(&self, _count: u16) {}
        fn will_download_images(&self, _count: u16) {}
    }

    #[test]
    fn a_tracker_that_stops_at_a_failed_image_stops_the_read() {
        let recording = Arc::new(Recording(std::sync::Mutex::new(vec![])));
        let urls = vec![UrlDesc {
            url: "https://site.com/a".to_string(),
            ..Default::default()
        }];
        let progress: Arc<dyn ProgressTracker> = Arc::new(StopsAtAnImage);
        // The page downloads, its image does not.
        let error = WebSource::new(urls, recording).read(&progress).unwrap_err();
        assert_eq!(error.cause, "No file https://site.com/a.png");
    }

    #[test]
    fn nested_pages_download_in_one_batch_and_a_page_that_is_gone_stands_in_its_place_with_why() {
        let recording = Arc::new(Recording(std::sync::Mutex::new(vec![])));
        let page = |path: &str, under: &[&str]| UrlDesc {
            url: format!("https://site.com/{}", path),
            sub_urls: under
                .iter()
                .map(|path| UrlDesc {
                    url: format!("https://site.com/{}", path),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let source = WebSource::new(vec![page("a", &["a/1"]), page("gone", &["gone/1"])], recording.clone());
        let progress: Arc<dyn ProgressTracker> = recording.clone();
        let document = source.read(&progress).unwrap();
        assert_eq!(
            recording.0.lock().unwrap()[..2],
            [
                "pages 4",
                "will https://site.com/a https://site.com/a/1 https://site.com/gone https://site.com/gone/1"
            ]
        );
        let placed: Vec<(&str, Vec<&str>)> = document
            .sections
            .iter()
            .map(|section| {
                (
                    section.attribution.source.as_str(),
                    section
                        .sections
                        .iter()
                        .map(|under| under.attribution.source.as_str())
                        .collect(),
                )
            })
            .collect();
        assert_eq!(
            placed,
            [
                ("https://site.com/a", vec!["https://site.com/a/1"]),
                ("https://site.com/gone", vec!["https://site.com/gone/1"])
            ]
        );
        // Empty, titled with its address, and missing with the reason, even
        // though a retry may not succeed.
        let gone = &document.sections[1];
        assert_eq!((gone.title.as_str(), gone.blocks.len()), ("https://site.com/gone", 0));
        assert_eq!(
            missing_page(&document, gone).map(|item| item.reason.as_str()),
            Some("No page https://site.com/gone")
        );
        assert!(!has_no_page(&document));
    }

    #[test]
    fn a_document_whose_first_page_is_gone_is_what_its_first_page_read_says() {
        let recording = Arc::new(Recording(std::sync::Mutex::new(vec![])));
        let urls = ["gone", "a"].map(|path| UrlDesc {
            url: format!("https://site.com/{}", path),
            ..Default::default()
        });
        let progress: Arc<dyn ProgressTracker> = recording.clone();
        let document = WebSource::new(urls.to_vec(), recording).read(&progress).unwrap();
        assert_eq!(document.sections[0].title, "https://site.com/gone");
        assert_eq!(document.details, proposed_details(Some(&document.sections[1]), ""));
        assert_ne!(document.details.title, "https://site.com/gone");
    }

    #[test]
    fn a_page_linked_to_that_is_gone_is_left_out_of_the_appendix() {
        let recording = Arc::new(Recording(std::sync::Mutex::new(vec![])));
        let site = LinkedSite {
            pages: HashMap::from([(
                "https://site.com/a",
                r#"<html><body><article><h1>A</h1>
                <p>This paragraph is long enough, with commas, for the page to be read as an article, which it is.</p>
                <p>It links to <a href="https://site.com/gone">a page that is gone</a>, which it is, and that is all.</p>
                </article></body></html>"#
                    .to_string(),
            )]),
            told: std::sync::Mutex::new(vec![]),
        };
        let source = WebSource {
            follow_internal_links: true,
            ..WebSource::new(
                vec![UrlDesc {
                    url: "https://site.com/a".to_string(),
                    ..Default::default()
                }],
                Arc::new(site),
            )
        };
        let progress: Arc<dyn ProgressTracker> = recording;
        let document = source.read(&progress).unwrap();
        // The user chose only page A: the missing page it links to does not become a chapter.
        assert_eq!(document.sections.len(), 1);
        assert!(document.missing.is_empty());
    }

    #[test]
    fn a_page_linked_to_that_robots_txt_forbids_is_not_followed() {
        let page = |title: &str, links: &str| {
            format!(
                r#"<html><body><article><h1>{}</h1>
                <p>This paragraph is long enough, with commas, for the page to be read as an article, which it is.</p>
                <p>It links to {}, which it does, and that is all there is to say of it.</p>
                </article></body></html>"#,
                title, links
            )
        };
        let site = || LinkedSite {
            pages: HashMap::from([
                (
                    "https://site.com/robots.txt",
                    "User-agent: *\nDisallow: /private/\nContent-Signal: ai-train=no\n".to_string(),
                ),
                (
                    "https://site.com/a",
                    page(
                        "A",
                        r#"<a href="https://site.com/b">an open page</a> and <a href="https://site.com/private/c">a private one</a>"#,
                    ),
                ),
                ("https://site.com/b", page("B", "nothing")),
                ("https://site.com/private/c", page("C", "nothing")),
            ]),
            told: std::sync::Mutex::new(vec![]),
        };
        let read = |downloader: Arc<dyn Downloader>| WebSource {
            follow_internal_links: true,
            ..WebSource::new(
                vec![UrlDesc {
                    url: "https://site.com/a".to_string(),
                    ..Default::default()
                }],
                downloader,
            )
        };
        let progress: Arc<dyn ProgressTracker> = Arc::new(Recording(std::sync::Mutex::new(vec![])));
        let followed = |document: &Document| -> Vec<String> {
            document.sections[1]
                .sections
                .iter()
                .map(|section| section.attribution.source.clone())
                .collect()
        };
        let document = read(Arc::new(site())).read(&progress).unwrap();
        // The chosen page, and the appendix of the pages followed from it: only the allowed one.
        assert_eq!(followed(&document), vec!["https://site.com/b"]);
        // The site's AI-use reservation is stored with the document.
        assert_eq!(
            document.reserved,
            vec![rknit_api::ir::Reservation {
                site: "site.com".to_string(),
                file: "robots.txt".to_string()
            }]
        );

        // A debug build may follow all of them, and still receives the reservation.
        struct Debugging(LinkedSite);
        impl Downloader for Debugging {
            fn download_url_content_as_string(&self, url: &str) -> Result<String> {
                self.0.download_url_content_as_string(url)
            }

            fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
                self.0.download_url_content(url)
            }

            fn courtesy(&self) -> Courtesy {
                Courtesy {
                    robots: false,
                    ..Courtesy::default()
                }
            }
        }
        let document = read(Arc::new(Debugging(site()))).read(&progress).unwrap();
        assert_eq!(
            followed(&document),
            vec!["https://site.com/b", "https://site.com/private/c"]
        );
        assert_eq!(document.reserved.len(), 1);
        // A chosen page is fetched regardless of robots.txt.
        let chosen = WebSource::new(
            vec![UrlDesc {
                url: "https://site.com/private/c".to_string(),
                ..Default::default()
            }],
            Arc::new(LinkedSite {
                pages: HashMap::from([
                    (
                        "https://site.com/robots.txt",
                        "User-agent: *\nDisallow: /private/\n".to_string(),
                    ),
                    ("https://site.com/private/c", page("C", "nothing")),
                ]),
                told: std::sync::Mutex::new(vec![]),
            }),
        );
        assert_eq!(
            chosen.read(&progress).unwrap().sections[0].attribution.source,
            "https://site.com/private/c"
        );
        assert!(chosen.read(&progress).unwrap().missing.is_empty());
    }

    #[test]
    fn a_chosen_page_with_nothing_readable_stands_in_its_place_with_why() {
        let recording = Arc::new(Recording(std::sync::Mutex::new(vec![])));
        let article = r#"<html><head><title>The Article</title></head><body><article><h1>The Article</h1>
            <p>This paragraph is long enough, with commas, for the page to be read as an article, which it is.</p>
            </article></body></html>"#;
        // A page whose text is written by a script, read without running it.
        let shell = r#"<html><head><title>Loading</title></head><body><div id="app"></div></body></html>"#;
        let site = LinkedSite {
            pages: HashMap::from([
                ("https://site.com/a", article.to_string()),
                ("https://site.com/app", shell.to_string()),
            ]),
            told: std::sync::Mutex::new(vec![]),
        };
        let urls = ["app", "a"].map(|path| UrlDesc {
            url: format!("https://site.com/{}", path),
            ..Default::default()
        });
        let progress: Arc<dyn ProgressTracker> = recording;
        let document = WebSource::new(urls.to_vec(), Arc::new(site)).read(&progress).unwrap();
        let shell = &document.sections[0];
        assert_eq!((shell.title.as_str(), shell.blocks.len()), ("https://site.com/app", 0));
        assert_eq!(
            missing_page(&document, shell).map(|item| item.reason.as_str()),
            Some("No readable content was found on the page")
        );
        // The book's details come from the page that was read.
        assert_eq!(document.details.title, "The Article");
    }
}
