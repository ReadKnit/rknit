//! Discovers candidate tables of contents on a web page so users can pick a
//! chapter list without manually selecting DOM elements. Candidates are
//! discovered from in-page link clusters and article lists, linked contents
//! pages, advertised RSS/Atom feeds, and the site's `sitemap.xml`.

use super::dom::{
    absolute_links_to_follow, normalize_text, parse_html_document, replace_relative_urls_with_absolute, NodeExt,
    NodeRef,
};
use super::robots::Robots;
use super::sitemap::{link_title, sitemap_from_html_str, sitemap_from_node};
use super::{Downloader, UrlDesc};
use kuchikikiki::traits::TendrilSink;
use kuchikikiki::NodeData;
use regex::Regex;
use rknit_api::contract::page_key;
use serde::Serialize;
use std::collections::{HashSet, VecDeque};
use std::sync::LazyLock;
use url::Url;

/// The minimum number of same-site links a cluster needs to be proposed.
const MIN_LINKS: usize = 3;
/// The maximum number of in-page candidates to return.
const MAX_PAGE_CANDIDATES: usize = 10;
/// Only follow explicit contents references, one level deep.
const MAX_CONTENTS_PAGES: usize = 3;
/// The maximum number of sitemap files one discovery reads: the index and its children.
const MAX_SITEMAP_FILES: usize = 12;

/// Names that sites give to the element that contains their table of contents.
static CONTENTS_HINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"toc|table-of-contents|contents|chapter|sidebar|sidenav|side-nav|docs|summary|archive|posts|book|tutorial",
    )
    .unwrap()
});
/// Names of link clusters that are not the content's table of contents.
static CHROME_HINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"footer|header|topbar|top-bar|navbar|social|breadcrumb|pagination|pager|tags|categor|share|related|comment|cookie|banner",
    )
    .unwrap()
});

/// Discovery method that produced a [`TocCandidate`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TocSource {
    /// In-page navigation or sidebar link cluster, preserving markup nesting.
    Navigation,
    /// Repeated article or post cards on the page (one link extracted per card).
    ArticleList,
    /// RSS or Atom feed linked from the page.
    Feed,
    /// Site `sitemap.xml` entries scoped to the page's path prefix.
    SitemapXml,
}

impl TocSource {
    /// Returns the canonical snake_case name (`"navigation"`, `"article_list"`,
    /// `"feed"`, or `"sitemap_xml"`).
    pub fn name(&self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|name| name.as_str().map(str::to_string))
            .unwrap_or_default()
    }
}

/// Candidate table of contents discovered on a page.
#[derive(Debug, Clone, Serialize)]
pub struct TocCandidate {
    pub source: TocSource,
    /// Optional descriptor extracted from the source (such as an `aria-label`,
    /// landmark region, feed title, or sitemap path prefix); may be empty.
    pub label: String,
    /// Total number of URLs in `urls`, including nested `sub_urls`.
    pub url_count: u16,
    pub urls: Vec<UrlDesc>,
}

impl TocCandidate {
    /// Creates a table of contents of the web pages that `urls` point to,
    /// regardless of how they were found. Each page appears once, without the
    /// fragment of its link. Links to anything that is not a web page are
    /// dropped.
    fn new(source: TocSource, label: String, urls: Vec<UrlDesc>) -> TocCandidate {
        let urls = keep_links(urls, &web_page_address, &mut HashSet::new());
        TocCandidate {
            source,
            label,
            url_count: count_urls(&urls).min(u16::MAX as usize) as u16,
            urls,
        }
    }
}

fn count_urls(urls: &[UrlDesc]) -> usize {
    urls.iter().map(|url| 1 + count_urls(&url.sub_urls)).sum()
}

fn collect_urls(urls: &[UrlDesc], all: &mut HashSet<String>) {
    for url in urls {
        all.insert(url.url.clone());
        collect_urls(&url.sub_urls, all);
    }
}

/// Returns the address of the web page that `href` points to, without its
/// fragment. Returns `None` for anything that is not a web page (`mailto:`,
/// `javascript:`, a PDF, an archive, an image) or not a valid URL.
fn web_page_address(href: &str) -> Option<String> {
    let target = Url::parse(href.trim()).ok()?;
    if !matches!(target.scheme(), "http" | "https") || is_file(&target) {
        return None;
    }
    Some(page_key(target.as_str()))
}

/// Fetch a page for discovery, resolving its links against the destination
/// of any redirects (for example, from `/book` to `/stable/book/`).
pub fn discover_toc_at(url: &str, downloader: &dyn Downloader) -> rknit_api::contract::Result<Vec<TocCandidate>> {
    let (html, address) = downloader.download_page(url)?;
    Ok(discover_toc(&html, &address, downloader))
}

/// Discovers all candidate tables of contents for `page_url`, ranked best
/// first. In addition to the page's own links, look for advertised contents
/// pages, RSS/Atom feeds and the site's XML sitemap through `downloader`.
/// If `page_url` itself is a feed, raw XML in `page_html` is parsed directly;
/// if a web view rendered the feed as HTML with no in-page candidates,
/// `page_url` is fetched directly to parse the underlying feed. Pages that
/// already yield in-page candidates are not re-downloaded.
pub fn discover_toc(page_html: &str, page_url: &str, downloader: &dyn Downloader) -> Vec<TocCandidate> {
    let Some(page) = Page::new(page_url) else {
        return vec![];
    };
    let doc = parse_page(page_html, &page);
    let mut candidates = candidates_in_document(&doc, &page);
    let robots = page
        .url
        .join("/robots.txt")
        .ok()
        .and_then(|url| downloader.download_url_content_as_string(url.as_str()).ok())
        .unwrap_or_default();
    let allowed = if downloader.courtesy().robots {
        Robots::parse(&robots)
    } else {
        Robots::default()
    };
    for address in contents_pages(&doc, &page)
        .into_iter()
        .filter(|url| allowed.allows(url))
        .take(MAX_CONTENTS_PAGES)
    {
        let Ok((html, final_url)) = downloader.download_page(&address) else {
            continue;
        };
        if !same_origin(&page, &final_url) || !allowed.allows(&final_url) {
            continue;
        }
        // Only inspect this document. Its own frames cannot trigger a crawl.
        if let Some(linked) = toc_candidates_in_page(&html, &final_url).into_iter().next() {
            include_contents(&mut candidates, linked);
        }
    }
    let own_feed = match feed_candidate(page_html, page_url) {
        None if candidates.is_empty() => toc_candidate_from_feed_address(page_url, downloader),
        own_feed => own_feed,
    };
    candidates.extend(own_feed);
    candidates.extend(toc_candidates_from_feeds(&doc, downloader));
    candidates.extend(sitemap_candidate(&page, &robots, &allowed, downloader));
    candidates
}

// ---------------------------------------------------------------------------
// In the page
// ---------------------------------------------------------------------------

pub(crate) struct Page {
    url: Url,
    /// The page's own address without its fragment. A link to one of the
    /// page's anchors is not a chapter. A link to the page itself is one,
    /// because the page the user opened is often a chapter of the book.
    pub(crate) own_address: String,
}

/// The extensions of link targets that are files and not web pages. A web
/// view downloads such a file or cannot display it as a page, so reading it
/// as a page fails.
const FILE_EXTENSIONS: [&str; 52] = [
    "pdf", "epub", "mobi", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "csv", "tsv",
    "json", "xml", "rss", "atom", "zip", "gz", "tgz", "tar", "bz2", "xz", "7z", "rar", "dmg", "pkg", "exe", "msi",
    "deb", "rpm", "apk", "iso", "png", "jpg", "jpeg", "gif", "webp", "avif", "svg", "ico", "bmp", "tif", "tiff", "mp3",
    "wav", "ogg", "mp4", "mov", "webm",
];

/// Returns whether `url` names a file that is not a web page.
fn is_file(url: &Url) -> bool {
    url.path_segments()
        .and_then(|mut segments| segments.next_back())
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(_, extension)| FILE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
}

fn host_without_www(url: &Url) -> Option<&str> {
    url.host_str().map(|host| host.strip_prefix("www.").unwrap_or(host))
}

impl Page {
    pub(crate) fn new(page_url: &str) -> Option<Page> {
        let url = Url::parse(page_url).ok()?;
        url.host_str()?;
        Some(Page {
            own_address: page_key(page_url),
            url,
        })
    }

    /// Returns the address of the web page a link points to, without its
    /// fragment. Returns `None` for a link to an anchor in this page, or to
    /// anything that is not a web page (`mailto:`, `javascript:`, a PDF, an
    /// archive, an image).
    fn page_address(&self, href: &str) -> Option<String> {
        let address = web_page_address(href)?;
        let to_a_place = Url::parse(href.trim()).is_ok_and(|target| target.fragment().is_some());
        (address != self.own_address || !to_a_place).then_some(address)
    }

    /// Returns the address a link points to when it is a page of this site
    /// (including the page itself, unless the link has a fragment), which is
    /// the definition of a chapter.
    pub(crate) fn chapter_address(&self, href: &str) -> Option<String> {
        self.page_address(href).filter(|address| {
            Url::parse(address).is_ok_and(|target| host_without_www(&target) == host_without_www(&self.url))
        })
    }
}

fn parse_page(page_html: &str, page: &Page) -> NodeRef {
    // HTML parsers normally keep <noscript> as raw text. Expose the
    // fallback markup to discovery without changing article extraction.
    let mut options = kuchikikiki::ParseOpts::default();
    options.tree_builder.scripting_enabled = false;
    let doc = kuchikikiki::parse_html_with_options(options).one(page_html);
    for fallback in doc.select("body noscript").unwrap().collect::<Vec<_>>() {
        let node = fallback.as_node();
        while let Some(child) = node.first_child() {
            node.insert_before(child);
        }
        node.detach();
    }
    let base_path = doc
        .select_first("base[href]")
        .ok()
        .and_then(|base| base.as_node().attr_value("href"))
        .unwrap_or_default();
    replace_relative_urls_with_absolute(&doc, page.url.as_str(), base_path.as_str());
    doc
}

fn same_origin(page: &Page, address: &str) -> bool {
    Url::parse(address)
        .is_ok_and(|url| url.origin() == page.url.origin() && url.username().is_empty() && url.password().is_none())
}

/// A book may serve its sidebar in a separate document. Limit requests to
/// frames identified as contents and links explicitly marked as such.
fn contents_pages(doc: &NodeRef, page: &Page) -> Vec<String> {
    static CONTENTS_FRAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(^|[^a-z0-9])(toc|contents|sidebar-iframe)([^a-z0-9]|$)").unwrap());
    let mut pages = vec![];
    for element in doc
        .select("iframe[src], frame[src], link[rel][href], a[rel][href]")
        .unwrap()
    {
        let node = element.as_node();
        let href = if matches!(node.element_name(), Some("iframe" | "frame")) {
            let src = node.attr_value("src").unwrap_or_default();
            let file = src
                .split(['?', '#'])
                .next()
                .unwrap_or_default()
                .rsplit('/')
                .next()
                .unwrap_or_default();
            let title = node.attr_value("title").unwrap_or_default();
            if !CONTENTS_FRAME.is_match(file)
                && !CONTENTS_FRAME.is_match(&title)
                && !CONTENTS_FRAME.is_match(&naming(node))
            {
                continue;
            }
            // The browser may already have populated this navigation tree.
            let sidebar = node.ancestors().find(|ancestor| {
                ancestor.element_name() == Some("nav") || ancestor.attr_value("role").as_deref() == Some("navigation")
            });
            if sidebar.is_some_and(|nav| nav.select("a[href]").unwrap().take(MIN_LINKS).count() == MIN_LINKS) {
                continue;
            }
            src
        } else if node
            .attr_value("rel")
            .unwrap_or_default()
            .split_ascii_whitespace()
            .any(|rel| rel.eq_ignore_ascii_case("contents") || rel.eq_ignore_ascii_case("toc"))
        {
            node.attr_value("href").unwrap_or_default()
        } else {
            continue;
        };
        let Some(address) = web_page_address(&href) else {
            continue;
        };
        if address != page.own_address && same_origin(page, &address) && !pages.contains(&address) {
            pages.push(address);
        }
    }
    pages
}

/// Prefer a complete book over a chapter's partial menu. Keep the order
/// and labels of unrelated in-page choices, including rendered sidebars.
fn include_contents(candidates: &mut Vec<TocCandidate>, linked: TocCandidate) {
    let addresses = |candidate: &TocCandidate| {
        let mut urls = HashSet::new();
        collect_urls(&candidate.urls, &mut urls);
        urls
    };
    let links = addresses(&linked);
    if candidates.iter().any(|local| links.is_subset(&addresses(local))) {
        return;
    }
    candidates.retain(|local| !addresses(local).is_subset(&links));
    let position = candidates
        .iter()
        .position(|local| local.url_count < linked.url_count)
        .unwrap_or(candidates.len());
    candidates.insert(position, linked);
}

#[derive(Default, Clone, Copy)]
struct Measure {
    /// The number of text characters, excluding whitespace.
    text: usize,
    /// The part of `text` that is inside links.
    link_text: usize,
    /// The number of links to pages of this site (including this page itself, without a fragment).
    chapter_links: usize,
}

impl Measure {
    /// Returns whether the element consists mostly of links, as a menu or a contents list does.
    fn is_dense(&self) -> bool {
        self.chapter_links >= MIN_LINKS && self.link_text * 10 >= self.text * 6
    }
}

fn can_hold_a_toc(name: &str) -> bool {
    matches!(
        name,
        "nav"
            | "aside"
            | "ul"
            | "ol"
            | "dl"
            | "menu"
            | "div"
            | "section"
            | "main"
            | "article"
            | "table"
            | "tbody"
            | "details"
            | "header"
            | "footer"
    )
}

struct Cluster {
    node: NodeRef,
    source: TocSource,
    urls: Vec<UrlDesc>,
    addresses: HashSet<String>,
}

/// Measures `node` and, while returning up the tree, collects every element
/// that looks like a table of contents.
fn measure(node: &NodeRef, page: &Page, clusters: &mut Vec<Cluster>) -> Measure {
    match node.data() {
        NodeData::Text(text) => {
            let text = text.borrow().chars().filter(|c| !c.is_whitespace()).count();
            return Measure {
                text,
                ..Default::default()
            };
        }
        NodeData::Element(_) => {}
        NodeData::Document(_) | NodeData::DocumentFragment => {}
        _ => return Measure::default(),
    }
    let name = node.element_name().unwrap_or_default().to_string();
    if matches!(
        name.as_str(),
        "script" | "style" | "noscript" | "template" | "head" | "svg"
    ) {
        return Measure::default();
    }

    let mut total = Measure::default();
    for child in node.children() {
        let measured = measure(&child, page, clusters);
        total.text += measured.text;
        total.link_text += measured.link_text;
        total.chapter_links += measured.chapter_links;
    }
    if name == "a" {
        total.link_text = total.text;
        let leads_to_chapter = node
            .attr_value("href")
            .and_then(|href| page.chapter_address(href.as_str()))
            .is_some();
        if leads_to_chapter {
            total.chapter_links += 1;
        }
        return total;
    }

    if can_hold_a_toc(name.as_str()) && total.chapter_links >= MIN_LINKS {
        let found = if total.is_dense() {
            Some((TocSource::Navigation, nested_links(node, page)))
        } else {
            repeated_item_links(node, page).map(|urls| (TocSource::ArticleList, urls))
        };
        if let Some((source, urls)) = found {
            let mut addresses = HashSet::new();
            collect_urls(&urls, &mut addresses);
            if addresses.len() >= MIN_LINKS {
                clusters.push(Cluster {
                    node: node.clone(),
                    source,
                    urls,
                    addresses,
                });
            }
        }
    }
    total
}

/// Filters `urls` to entries for which `address_of` returns a unique `Some`
/// URL; children of dropped entries are promoted to the parent's position.
fn keep_links(
    urls: Vec<UrlDesc>,
    address_of: &impl Fn(&str) -> Option<String>,
    seen: &mut HashSet<String>,
) -> Vec<UrlDesc> {
    let mut kept = vec![];
    for url in urls {
        let address = address_of(url.url.as_str()).filter(|address| seen.insert(address.clone()));
        let mut sub_urls = keep_links(url.sub_urls, address_of, seen);
        match address {
            Some(address) => kept.push(UrlDesc {
                url: address,
                title: url.title,
                sub_urls,
            }),
            None => kept.append(&mut sub_urls),
        }
    }
    kept
}

/// Extracts nested links from a dense link cluster using the same markup
/// hierarchy logic as user-selected containers.
fn nested_links(node: &NodeRef, page: &Page) -> Vec<UrlDesc> {
    let urls = sitemap_from_html_str(node.to_string().as_str(), page.url.as_str());
    keep_links(urls, &|href| page.chapter_address(href), &mut HashSet::new())
}

/// Extracts deduplicated web page links from a user-selected HTML fragment
/// (`html`) on `page_url`, preserving markup nesting and stripping URL
/// fragments. Cross-site links are kept because the user explicitly selected
/// them; in-page anchors and non-HTML files are omitted.
pub fn links_in_html(html: &str, page_url: &str) -> Vec<UrlDesc> {
    let Some(page) = Page::new(page_url) else {
        return vec![];
    };
    let part = parse_html_document(html);
    absolute_links_to_follow(&part, page.url.as_str());
    keep_links(
        sitemap_from_node(&part),
        &|href| page.page_address(href),
        &mut HashSet::new(),
    )
}

/// Returns the link an item starts with: its first link, when no text comes
/// before that link. A link further into a sentence is part of the prose.
fn leading_link(item: &NodeRef) -> Option<NodeRef> {
    for node in item.inclusive_descendants() {
        if node.element_name() == Some("a") {
            return node.attr_value("href").map(|_| node);
        }
        if let NodeData::Text(text) = node.data() {
            if !text.borrow().trim().is_empty() {
                return None;
            }
        }
    }
    None
}

/// For an element whose children repeat (posts, cards, rows), returns the
/// main link of each item: the link in its heading when it has one,
/// otherwise the link the item starts with.
fn repeated_item_links(node: &NodeRef, page: &Page) -> Option<Vec<UrlDesc>> {
    let children: Vec<NodeRef> = node.children().filter(|child| child.as_element().is_some()).collect();
    let repeated_name = children
        .iter()
        .filter_map(|child| child.element_name())
        .max_by_key(|name| {
            children
                .iter()
                .filter(|child| child.element_name() == Some(name))
                .count()
        })?
        .to_string();
    let items: Vec<&NodeRef> = children
        .iter()
        .filter(|child| child.element_name() == Some(repeated_name.as_str()))
        .collect();
    if items.len() < MIN_LINKS {
        return None;
    }

    let chapter_link = |a: &NodeRef, keep_long_title: bool| {
        let address = page.chapter_address(a.attr_value("href")?.as_str())?;
        let text = a.text_contents();
        let title = if keep_long_title {
            normalize_text(text.as_str())
        } else {
            link_title(text.as_str())
        };
        Some(UrlDesc {
            url: address,
            title,
            sub_urls: vec![],
        })
    };
    let mut seen = HashSet::new();
    let mut urls = vec![];
    for item in &items {
        let link = item
            .select("h1 a[href], h2 a[href], h3 a[href], h4 a[href], h5 a[href], h6 a[href]")
            .unwrap()
            .find_map(|a| chapter_link(a.as_node(), true))
            .or_else(|| leading_link(item).and_then(|a| chapter_link(&a, false)));
        if let Some(link) = link {
            if seen.insert(link.url.clone()) {
                urls.push(link);
            }
        }
    }
    if urls.len() >= MIN_LINKS && urls.len() * 10 >= items.len() * 6 {
        Some(urls)
    } else {
        None
    }
}

/// Returns the names of the element and its three nearest ancestors: tag
/// names, ids, classes, roles and labels, lowercased.
fn naming(node: &NodeRef) -> String {
    let mut naming = String::new();
    for element in node.inclusive_ancestors().take(4) {
        let parts = [
            element.element_name().map(String::from),
            element.attr_value("id"),
            element.attr_value("class"),
            element.attr_value("role"),
            element.attr_value("aria-label"),
        ];
        for part in parts.iter().flatten() {
            naming.push_str(part.to_lowercase().as_str());
            naming.push(' ');
        }
    }
    naming
}

fn score(cluster: &Cluster) -> f32 {
    let naming = naming(&cluster.node);
    let mut score = cluster.addresses.len() as f32;
    if CONTENTS_HINT.is_match(naming.as_str()) {
        score *= 1.5;
    }
    if CHROME_HINT.is_match(naming.as_str()) {
        score *= 0.3;
    }
    score
}

fn label(cluster: &Cluster) -> String {
    let named = cluster
        .node
        .inclusive_ancestors()
        .take(4)
        .find_map(|element| element.attr_value("aria-label"))
        .map(|label| normalize_text(label.as_str()))
        .filter(|label| !label.is_empty());
    if let Some(named) = named {
        return named;
    }
    let naming = naming(&cluster.node);
    let place = if naming.contains("footer") {
        "Footer links"
    } else if naming.contains("header") || naming.contains("navbar") || naming.contains("topbar") {
        "Header menu"
    } else if naming.contains("aside") || naming.contains("sidebar") || naming.contains("sidenav") {
        "Sidebar"
    } else if naming.contains("nav") || naming.contains("menu") {
        "Navigation"
    } else {
        ""
    };
    place.to_string()
}

/// Returns the tables of contents found in the page itself, best first. A
/// link counts when it points to a page of the same site, including the page
/// itself. A link to an anchor of the page does not count.
pub fn toc_candidates_in_page(page_html: &str, page_url: &str) -> Vec<TocCandidate> {
    let page = match Page::new(page_url) {
        Some(page) => page,
        None => return vec![],
    };
    let doc = parse_page(page_html, &page);
    candidates_in_document(&doc, &page)
}

fn candidates_in_document(doc: &NodeRef, page: &Page) -> Vec<TocCandidate> {
    let mut clusters = vec![];
    measure(doc, page, &mut clusters);

    // A wrapper adds little to the cluster inside it that contains most of its
    // links. Propose that cluster, not the wrapper with the menus around it.
    let is_wrapper = |outer: &Cluster| {
        clusters.iter().any(|inner| {
            inner.node != outer.node
                && inner.node.ancestors().any(|ancestor| ancestor == outer.node)
                && inner.addresses.len() * 10 >= outer.addresses.len() * 8
                && inner.addresses.len() < outer.addresses.len()
        })
    };
    let mut kept: Vec<&Cluster> = clusters.iter().filter(|c| !is_wrapper(c)).collect();
    kept.sort_by(|a, b| {
        b.addresses
            .len()
            .cmp(&a.addresses.len())
            // Of two clusters with the same links, prefer the one with nesting.
            .then((a.source == TocSource::ArticleList).cmp(&(b.source == TocSource::ArticleList)))
    });

    // A part of a kept cluster (a sub-list of a contents list) is not a
    // separate table of contents.
    let mut distinct: Vec<&Cluster> = vec![];
    for cluster in kept {
        if !distinct
            .iter()
            .any(|larger| cluster.addresses.is_subset(&larger.addresses))
        {
            distinct.push(cluster);
        }
    }

    distinct.sort_by(|a, b| score(b).total_cmp(&score(a)));
    distinct
        .into_iter()
        .take(MAX_PAGE_CANDIDATES)
        .map(|cluster| TocCandidate::new(cluster.source, label(cluster), cluster.urls.clone()))
        .collect()
}

// ---------------------------------------------------------------------------
// Feeds
// ---------------------------------------------------------------------------

fn parse_xml(xml: &str) -> Option<roxmltree::Document<'_>> {
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    roxmltree::Document::parse_with_options(xml.trim_start_matches('\u{feff}').trim_start(), options).ok()
}

fn child_text<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.children()
        .find(|child| child.tag_name().name() == name)
        .and_then(|child| child.text())
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Returns the title and the entries of an RSS or Atom feed, in the feed's
/// order. Entry links are resolved against `feed_url`.
fn feed_entries(xml: &str, feed_url: &str) -> Option<(String, Vec<UrlDesc>)> {
    let doc = parse_xml(xml)?;
    let base = Url::parse(feed_url).ok()?;
    let root = doc.root_element();
    let (holder, entry_name) = match root.tag_name().name() {
        "feed" => (root, "entry"),
        // RSS 2.0 puts its items inside <channel>. RSS 1.0 puts them next to it.
        _ => (
            root.children().find(|child| child.tag_name().name() == "channel")?,
            "item",
        ),
    };
    let title = child_text(holder, "title").map(normalize_text).unwrap_or_default();

    let mut urls = vec![];
    for entry in root.descendants().filter(|node| node.tag_name().name() == entry_name) {
        let link = if entry_name == "entry" {
            entry
                .children()
                .filter(|child| child.tag_name().name() == "link")
                .find(|link| matches!(link.attribute("rel"), None | Some("alternate")))
                .and_then(|link| link.attribute("href"))
        } else {
            child_text(entry, "link").or_else(|| {
                entry
                    .children()
                    .find(|child| child.tag_name().name() == "guid" && child.attribute("isPermaLink") != Some("false"))
                    .and_then(|guid| guid.text())
                    .map(str::trim)
            })
        };
        if let Some(url) = link.and_then(|link| base.join(link).ok()) {
            urls.push(UrlDesc {
                url: url.to_string(),
                title: child_text(entry, "title").map(normalize_text).unwrap_or_default(),
                sub_urls: vec![],
            });
        }
    }
    Some((title, urls))
}

fn feed_candidate(xml: &str, feed_url: &str) -> Option<TocCandidate> {
    let (title, urls) = feed_entries(xml, feed_url)?;
    Some(TocCandidate::new(TocSource::Feed, title, urls)).filter(|candidate| candidate.url_count > 0)
}

/// Returns the entries of the feed at `address`, when the address the user
/// gave is itself an RSS or Atom feed and not a page.
pub(crate) fn toc_candidate_from_feed_address(address: &str, downloader: &dyn Downloader) -> Option<TocCandidate> {
    let xml = downloader.download_url_content_as_string(address).ok()?;
    feed_candidate(xml.as_str(), address)
}

/// Returns one candidate for each feed the page advertises in its `<head>`.
fn toc_candidates_from_feeds(doc: &NodeRef, downloader: &dyn Downloader) -> Vec<TocCandidate> {
    let mut feed_urls: Vec<String> = vec![];
    for link in doc.select("link[rel~=alternate][href]").unwrap() {
        let kind = link.as_node().attr_value("type").unwrap_or_default();
        let href = link.as_node().attr_value("href").unwrap_or_default();
        if (kind.contains("rss") || kind.contains("atom")) && !feed_urls.contains(&href) {
            feed_urls.push(href);
        }
    }

    feed_urls
        .iter()
        .filter_map(|feed_url| {
            let xml = downloader.download_url_content_as_string(feed_url).ok()?;
            feed_candidate(xml.as_str(), feed_url)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// sitemap.xml
// ---------------------------------------------------------------------------

#[derive(Default)]
struct SitemapFile {
    pages: Vec<String>,
    /// The sitemap files that a sitemap index lists.
    sitemaps: Vec<String>,
}

fn read_sitemap_file(xml: &str) -> Option<SitemapFile> {
    let doc = parse_xml(xml)?;
    let root = doc.root_element();
    let locations = |entry_name: &str| -> Vec<String> {
        root.children()
            .filter(|child| child.tag_name().name() == entry_name)
            .filter_map(|entry| child_text(entry, "loc"))
            .map(String::from)
            .collect()
    };
    Some(SitemapFile {
        pages: locations("url"),
        sitemaps: locations("sitemap"),
    })
}

/// Discovers pages under `page_url`'s directory from the site's XML sitemap
/// (for example, `https://site.com/docs/intro` matches URLs under `/docs/`).
/// Sitemaps carry neither titles nor hierarchy, so this returns a flat list
/// whose titles are populated during fetch.
fn sitemap_candidate(page: &Page, robots: &str, allowed: &Robots, downloader: &dyn Downloader) -> Option<TocCandidate> {
    let mut pending: VecDeque<String> = robots
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case("sitemap")
                .then(|| value.trim().to_string())
        })
        .collect();
    if pending.is_empty() {
        pending.push_back(page.url.join("/sitemap.xml").ok()?.to_string());
    }

    let folder = page.url.join(".").ok()?;
    let mut read = HashSet::new();
    let mut seen = HashSet::new();
    let mut urls = vec![];
    // Read in the order they are listed, so the files read before the limit
    // are the first ones.
    while let Some(sitemap_url) = pending.pop_front() {
        if read.len() >= MAX_SITEMAP_FILES || !read.insert(sitemap_url.clone()) {
            continue;
        }
        let file = downloader
            .download_url_content_as_string(sitemap_url.as_str())
            .ok()
            .and_then(|xml| read_sitemap_file(xml.as_str()))
            .unwrap_or_default();
        pending.extend(file.sitemaps);
        for location in file.pages {
            let under_folder = Url::parse(location.as_str()).is_ok_and(|url| {
                host_without_www(&url) == host_without_www(&folder) && url.path().starts_with(folder.path())
            });
            if under_folder && allowed.allows(&location) && seen.insert(location.clone()) {
                urls.push(UrlDesc {
                    url: location,
                    ..Default::default()
                });
            }
        }
    }
    let label = folder.path().to_string();
    Some(TocCandidate::new(TocSource::SitemapXml, label, urls))
        .filter(|candidate| candidate.url_count as usize >= MIN_LINKS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::Error;
    use rknit_api::contract::Result;
    use std::collections::HashMap;

    /// Mock downloader serving only the URLs registered in a test map.
    struct SavedPages(HashMap<&'static str, &'static str>);

    impl Downloader for SavedPages {
        fn download_url_content_as_string(&self, url: &str) -> Result<String> {
            self.0
                .get(url)
                .map(|content| content.to_string())
                .ok_or_else(|| Error::new(format!("not saved: {}", url)))
        }

        fn is_html_url(&self, url: &str) -> Result<bool> {
            Ok(self.0.contains_key(url))
        }

        fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
            self.download_url_content_as_string(url).map(String::into_bytes)
        }
    }

    fn toc_candidate_from_sitemap_xml(page_url: &str, downloader: &dyn Downloader) -> Option<TocCandidate> {
        discover_toc("", page_url, downloader)
            .into_iter()
            .find(|candidate| candidate.source == TocSource::SitemapXml)
    }

    fn url(url: &str, title: &str, sub_urls: Vec<UrlDesc>) -> UrlDesc {
        UrlDesc {
            url: url.to_string(),
            title: title.to_string(),
            sub_urls,
        }
    }

    const BOOK_PAGE: &str = r##"<html><head><title>Intro - The Book</title></head><body>
        <header class="site-header"><ul>
            <li><a href="/">Home</a></li><li><a href="/about">About</a></li>
            <li><a href="/pricing">Pricing</a></li><li><a href="https://twitter.com/book">Twitter</a></li>
        </ul></header>
        <div class="layout">
          <nav id="sidebar" aria-label="Table of contents"><ol>
            <li><a href="intro.html">Introduction</a></li>
            <li><a href="basics.html">Basics</a>
              <ol>
                <li><a href="basics/types.html">Types</a></li>
                <li><a href="basics/flow.html#loops">Control flow</a></li>
                <li><a href="basics/errors.html">Errors</a></li>
              </ol>
            </li>
            <li><a href="/book/advanced.html">Advanced</a></li>
          </ol></nav>
          <main>
            <h1>Introduction</h1>
            <ul class="on-this-page">
              <li><a href="#why">Why</a></li><li><a href="#how">How</a></li><li><a href="#what">What</a></li>
            </ul>
            <p>A long paragraph of prose that makes the main column anything but a list of links,
            with a single <a href="/book/basics.html">link to the basics</a> in the middle of it.</p>
          </main>
        </div>
        <footer><a href="/terms">Terms</a> <a href="/privacy">Privacy</a> <a href="/contact">Contact</a></footer>
    </body></html>"##;

    #[test]
    fn the_contents_sidebar_outranks_the_site_menus() {
        let candidates = toc_candidates_in_page(BOOK_PAGE, "https://site.com/book/intro.html");

        let labels: Vec<&str> = candidates.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["Table of contents", "Header menu", "Footer links"]);

        // The nesting follows the markup. The page itself is a chapter, but its
        // anchors are not. Fragments are dropped. The link in the prose is not
        // a candidate.
        let toc = &candidates[0];
        assert_eq!(toc.source, TocSource::Navigation);
        assert_eq!(toc.url_count, 6);
        assert_eq!(
            toc.urls,
            vec![
                url("https://site.com/book/intro.html", "Introduction", vec![]),
                url(
                    "https://site.com/book/basics.html",
                    "Basics",
                    vec![
                        url("https://site.com/book/basics/types.html", "Types", vec![]),
                        url("https://site.com/book/basics/flow.html", "Control flow", vec![]),
                        url("https://site.com/book/basics/errors.html", "Errors", vec![]),
                    ]
                ),
                url("https://site.com/book/advanced.html", "Advanced", vec![]),
            ]
        );
        // The link to another site is not part of the header's menu.
        assert_eq!(candidates[1].url_count, 3);
    }

    /// The links the user picks are read like a table of contents: pages, each
    /// once, nested. Anchors in the page and non-page targets are dropped.
    #[test]
    fn picked_links_are_the_pages_they_lead_to() {
        let picked = r##"<div><ul class="toc">
            <li><a href="#top">Back to top</a></li>
            <li><a href="guide.html#start">Guide</a>
              <ul>
                <li><a href="guide.html#setup">Setup</a></li>
                <li><a href="guide/install.html">Install</a></li>
              </ul></li>
            <li><a href="mailto:author@site.com">Write to us</a></li>
            <li><a href="javascript:void(0)">Menu</a></li>
            <li><a href="slides.PDF">Slides</a></li>
            <li><a href="/downloads/examples.zip?v=2">Examples</a></li>
            <li><a href="https://other.org/reading.html">Further reading</a></li>
        </ul></div>"##;
        assert_eq!(
            links_in_html(picked, "https://site.com/docs/index.html"),
            vec![
                url(
                    "https://site.com/docs/guide.html",
                    "Guide",
                    vec![url("https://site.com/docs/guide/install.html", "Install", vec![])]
                ),
                url("https://other.org/reading.html", "Further reading", vec![]),
            ]
        );
    }

    #[test]
    fn posts_with_excerpts_give_their_headline_links() {
        let page = r##"<html><body>
            <div class="posts">
              <article><h2><a href="/blog/one">The first post has a headline that runs well past ten words in total</a></h2>
                <p>An excerpt long enough that the links are a small part of the text in this list of posts.
                <a href="/tags/rust">rust</a> <a href="/blog/one#more">Read more</a></p></article>
              <article><h2><a href="/blog/two">Second</a></h2>
                <p>Another excerpt, again long enough to keep the share of link text in the list quite low.
                <a href="/tags/swift">swift</a> <a href="/blog/two#more">Read more</a></p></article>
              <article><h2><a href="/blog/three">Third</a></h2>
                <p>And a third excerpt, written to the same length as the two excerpts that came before it.
                <a href="/tags/rust">rust</a> <a href="/blog/three#more">Read more</a></p></article>
            </div>
        </body></html>"##;

        let candidates = toc_candidates_in_page(page, "https://site.com/blog/");

        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].source, TocSource::ArticleList);
        assert_eq!(
            candidates[0].urls,
            vec![
                url(
                    "https://site.com/blog/one",
                    "The first post has a headline that runs well past ten words in total",
                    vec![]
                ),
                url("https://site.com/blog/two", "Second", vec![]),
                url("https://site.com/blog/three", "Third", vec![]),
            ]
        );
    }

    #[test]
    fn a_page_of_prose_has_no_candidates() {
        let page = r##"<html><body><article><p>Text with <a href="/a">one</a> link.</p>
            <p>More text and <a href="/b">another</a>.</p><p>Then <a href="/c">a third</a>, all in prose
            that is far longer than the few words the three links in it are made of.</p></article></body></html>"##;
        assert!(toc_candidates_in_page(page, "https://site.com/post").is_empty());
    }

    #[test]
    fn a_redirected_book_uses_the_final_url_and_the_contents_pages_own_base() {
        struct Redirect;
        impl Downloader for Redirect {
            fn download_page(&self, url: &str) -> Result<(String, String)> {
                let (html, address) = match url {
                    "https://site.com/book" => (
                        r#"<nav aria-label="Table of contents"><noscript>
                            <iframe src="../contents.html"></iframe></noscript></nav>"#,
                        "https://site.com/stable/book/intro.html",
                    ),
                    "https://site.com/stable/contents.html" => (
                        r#"<base href="../chapters/"><ol>
                            <li><a href="one">One</a></li><li><a href="two">Two</a></li>
                            <li><a href="three">Three</a></li></ol>"#,
                        "https://site.com/stable/nav/index.html",
                    ),
                    _ => panic!("unexpected page: {url}"),
                };
                Ok((html.to_owned(), address.to_owned()))
            }
            fn download_url_content_as_string(&self, url: &str) -> Result<String> {
                assert!(matches!(
                    url,
                    "https://site.com/robots.txt" | "https://site.com/sitemap.xml"
                ));
                Ok(String::new())
            }
            fn download_url_content(&self, _: &str) -> Result<Vec<u8>> {
                unreachable!()
            }
        }
        let found = discover_toc_at("https://site.com/book", &Redirect).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].urls[0].url, "https://site.com/stable/chapters/one");
    }

    #[test]
    fn inline_fallbacks_and_rendered_navigation_do_not_duplicate_a_sidebar() {
        let page = r#"<nav><noscript><ul>
            <li><a href="one">One</a></li><li><a href="two">Two</a></li>
            <li><a href="three">Three</a></li></ul></noscript></nav>"#;
        let address = "https://site.com/book/";
        let local = toc_candidates_in_page(page, address);
        assert_eq!(local[0].url_count, 3);
        let rendered = page.replace("<noscript>", "").replace(
            "</noscript>",
            r#"<noscript><iframe src="toc.html"></iframe></noscript>"#,
        );
        let site = SavedPages(HashMap::from([("https://site.com/book/toc.html", BOOK_PAGE)]));
        let found = discover_toc(&rendered, address, &site);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].urls, local[0].urls);
    }

    #[test]
    fn only_explicit_local_contents_are_followed_once_and_robots_rules_apply() {
        let page = r##"<base href="/guide/"><link rel="Contents" href="chapters#one">
            <link rel="toc" href="chapters#two"><link rel="contents" href="restricted">
            <iframe src="https://other.com/toc.html"></iframe>
            <iframe src="/player.html"></iframe><iframe src="/toc.html#self"></iframe>"##;
        let address = "https://site.com/toc.html";
        let doc = parse_page(page, &Page::new(address).unwrap());
        assert_eq!(
            contents_pages(&doc, &Page::new(address).unwrap()),
            ["https://site.com/guide/chapters", "https://site.com/guide/restricted"]
        );
        let site = SavedPages(HashMap::from([
            (
                "https://site.com/robots.txt",
                "User-agent: *\nDisallow: /guide/restricted",
            ),
            ("https://site.com/guide/restricted", BOOK_PAGE),
            (
                "https://site.com/guide/chapters",
                r#"<iframe src="/nested/toc.html"></iframe>"#,
            ),
            ("https://site.com/nested/toc.html", BOOK_PAGE),
        ]));
        assert!(discover_toc(page, address, &site).is_empty());
    }

    #[test]
    fn a_larger_contents_list_supersedes_a_partial_menu_but_keeps_unrelated_choices() {
        let page = r#"<link rel="contents" href="full.html"><nav>
            <a href="one">One</a><a href="two">Two</a><a href="three">Three</a></nav>
            <footer><a href="/a">A</a><a href="/b">B</a><a href="/c">C</a></footer>"#;
        let full = r#"<ol><li><a href="one">One</a></li><li><a href="two">Two</a></li>
            <li><a href="three">Three</a></li><li><a href="four">Four</a></li></ol>"#;
        let site = SavedPages(HashMap::from([("https://site.com/full.html", full)]));
        let found = discover_toc(page, "https://site.com/", &site);
        assert_eq!(found.iter().map(|c| c.url_count).collect::<Vec<_>>(), [4, 3]);
        assert_eq!(found[1].label, "Footer links");
    }

    #[test]
    fn feeds_the_page_advertises_become_candidates() {
        let page = r##"<html><head>
            <link rel="alternate" type="application/rss+xml" href="/feed.xml">
            <link rel="alternate" type="application/atom+xml" href="https://site.com/atom.xml">
            <link rel="alternate" hreflang="fr" href="/fr/">
        </head><body></body></html>"##;
        let downloader = SavedPages(HashMap::from([
            (
                "https://site.com/feed.xml",
                r##"<?xml version="1.0"?><rss version="2.0"><channel><title>Site &amp; Blog</title>
                    <link>https://site.com/</link>
                    <item><title>Newest</title><link>https://site.com/blog/newest</link></item>
                    <item><title>Older</title><guid>https://site.com/blog/older</guid></item>
                    <item><title>No address</title><guid isPermaLink="false">tag:1</guid></item>
                </channel></rss>"##,
            ),
            (
                "https://site.com/atom.xml",
                r##"<feed xmlns="http://www.w3.org/2005/Atom"><title>Atom title</title>
                    <link rel="self" href="https://site.com/atom.xml"/>
                    <entry><title>Entry</title><link rel="edit" href="/edit/1"/><link href="/blog/entry"/></entry>
                </feed>"##,
            ),
        ]));

        let candidates = discover_toc(page, "https://site.com/blog/", &downloader);

        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].label, "Site & Blog");
        assert_eq!(
            candidates[0].urls,
            vec![
                url("https://site.com/blog/newest", "Newest", vec![]),
                url("https://site.com/blog/older", "Older", vec![]),
            ]
        );
        // The address of a feed is a candidate by itself. The address of a page is not.
        let own = toc_candidate_from_feed_address("https://site.com/feed.xml", &downloader).unwrap();
        assert_eq!(own.label, "Site & Blog");
        assert_eq!(own.url_count, 2);
        assert!(toc_candidate_from_feed_address("https://site.com/blog/", &downloader).is_none());

        assert_eq!(candidates[1].label, "Atom title");
        assert_eq!(
            candidates[1].urls,
            vec![url("https://site.com/blog/entry", "Entry", vec![])]
        );
    }

    #[test]
    fn the_sitemap_is_narrowed_to_the_pages_folder_and_to_what_robots_txt_allows() {
        let downloader = SavedPages(HashMap::from([
            (
                "https://site.com/robots.txt",
                "User-agent: *\nDisallow: /docs/drafts/\nSitemap: https://site.com/sitemap_index.xml\n",
            ),
            (
                "https://site.com/sitemap_index.xml",
                r##"<sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
                    <sitemap><loc>https://site.com/sitemap-docs.xml</loc></sitemap>
                </sitemapindex>"##,
            ),
            (
                "https://site.com/sitemap-docs.xml",
                r##"<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
                    <url><loc>https://site.com/docs/intro</loc></url>
                    <url><loc>https://site.com/docs/guide/setup</loc></url>
                    <url><loc>https://site.com/docs/guide/usage</loc></url>
                    <url><loc>https://site.com/blog/news</loc></url>
                    <url><loc>https://site.com/docs/intro</loc></url>
                    <url><loc>https://site.com/docs/drafts/next</loc></url>
                </urlset>"##,
            ),
        ]));

        let candidate = toc_candidate_from_sitemap_xml("https://site.com/docs/intro", &downloader).unwrap();

        assert_eq!(candidate.label, "/docs/");
        assert_eq!(
            candidate.urls,
            vec![
                url("https://site.com/docs/intro", "", vec![]),
                url("https://site.com/docs/guide/setup", "", vec![]),
                url("https://site.com/docs/guide/usage", "", vec![]),
            ]
        );

        // No robots.txt and no sitemap.xml: no candidate.
        let nothing = SavedPages(HashMap::new());
        assert!(toc_candidate_from_sitemap_xml("https://site.com/docs/intro", &nothing).is_none());
    }

    /// Whether from a feed or a sitemap, a table of contents contains web
    /// pages, each once: a link with a fragment counts as that page, and a
    /// file is not a page.
    #[test]
    fn a_feed_and_a_sitemap_give_each_page_once_without_its_places_or_files() {
        let downloader = SavedPages(HashMap::from([
            (
                "https://site.com/feed.xml",
                r##"<?xml version="1.0"?><rss version="2.0"><channel><title>Blog</title>
                    <item><title>Post</title><link>https://site.com/blog/post#comments</link></item>
                    <item><title>Post, updated</title><link>https://site.com/blog/post#update</link></item>
                    <item><title>Slides</title><link>https://site.com/blog/slides.pdf</link></item>
                    <item><title>Next</title><link>https://site.com/blog/next</link></item>
                </channel></rss>"##,
            ),
            (
                "https://site.com/sitemap.xml",
                r##"<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
                    <url><loc>https://site.com/docs/intro</loc></url>
                    <url><loc>https://site.com/docs/intro#start</loc></url>
                    <url><loc>https://site.com/docs/setup</loc></url>
                    <url><loc>https://site.com/docs/guide.pdf</loc></url>
                    <url><loc>https://site.com/docs/usage</loc></url>
                </urlset>"##,
            ),
        ]));

        let feed = toc_candidate_from_feed_address("https://site.com/feed.xml", &downloader).unwrap();
        assert_eq!(
            feed.urls,
            vec![
                url("https://site.com/blog/post", "Post", vec![]),
                url("https://site.com/blog/next", "Next", vec![])
            ]
        );
        assert_eq!(feed.url_count, 2);

        let sitemap = toc_candidate_from_sitemap_xml("https://site.com/docs/intro", &downloader).unwrap();
        let addresses: Vec<&str> = sitemap.urls.iter().map(|url| url.url.as_str()).collect();
        assert_eq!(
            addresses,
            [
                "https://site.com/docs/intro",
                "https://site.com/docs/setup",
                "https://site.com/docs/usage"
            ]
        );
        assert_eq!(sitemap.url_count, 3);
    }

    #[test]
    fn a_page_with_its_own_contents_is_not_asked_for_again_and_a_feed_is_read_as_it_came() {
        // Nothing is saved: downloading the page itself would fail, and there is no feed or sitemap.
        let nothing = SavedPages(HashMap::new());
        let candidates = discover_toc(BOOK_PAGE, "https://site.com/book/intro.html", &nothing);
        assert_eq!(candidates[0].source, TocSource::Navigation);

        let feed = r#"<rss version="2.0"><channel><title>Blog</title>
            <item><title>Newest</title><link>https://site.com/blog/newest</link></item>
            <item><title>Older</title><link>https://site.com/blog/older</link></item>
        </channel></rss>"#;
        let candidates = discover_toc(feed, "https://site.com/feed.xml", &nothing);
        assert_eq!(
            (candidates.len(), candidates[0].label.as_str(), candidates[0].url_count),
            (1, "Blog", 2)
        );
    }
}
