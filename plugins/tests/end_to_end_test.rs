//! Runs the engine over the test sites: each site is read once into the IR, then every renderer
//! runs over the same document.

mod common;
#[path = "../../fixtures/test_sites.rs"]
#[allow(dead_code)]
mod test_sites;

use common::save;
use kuchikikiki::traits::TendrilSink;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rknit_api::plugin::RendererPlugin;
use rknit_core::contract::*;
use rknit_core::ir::*;
use rknit_core::web::sitemap::sitemap_from_html_str;
use rknit_core::web::{UrlDesc, WebSource};
use rknit_core::Exporting;
use rknit_plugins::epub::{chapter_paths, cover_from_file, Epub, EpubPackage};
use rknit_plugins::html::{image_src_as_is, Html};
use rknit_plugins::jsonl::Jsonl;
use rknit_plugins::markdown::{section_files, Markdown, MarkdownFolder};
use rknit_plugins::{plugin_named, plugins, Settings};
use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tempfile::TempDir;
use test_sites::*;

#[derive(Clone, Copy, Debug)]
enum Site {
    /// Tutorials with images and Swift code blocks, plus the tutorials they link to.
    Tutorials,
    /// Book chapters that link to sections of each other.
    Handbook,
}

const SITES: [Site; 2] = [Site::Tutorials, Site::Handbook];

impl Site {
    fn folder(self) -> &'static str {
        match self {
            Site::Tutorials => TUTORIALS,
            Site::Handbook => HANDBOOK,
        }
    }

    fn downloader(self) -> DownloaderFromLocalCache {
        DownloaderFromLocalCache {
            site: self.folder(),
            latency: Duration::ZERO,
        }
    }

    /// The pages the user asks the engine to fetch.
    fn sitemap(self) -> Vec<UrlDesc> {
        match self {
            Site::Tutorials => sitemap_from_html_str(SITEMAP_CONTAINER, TUTORIALS_URL),
            Site::Handbook => handbook_urls(),
        }
    }

    /// The site's document, read once for all the tests in this file.
    fn book(self) -> &'static Document {
        static TUTORIALS_BOOK: OnceLock<Document> = OnceLock::new();
        static HANDBOOK_BOOK: OnceLock<Document> = OnceLock::new();
        let cell = match self {
            Site::Tutorials => &TUTORIALS_BOOK,
            Site::Handbook => &HANDBOOK_BOOK,
        };
        cell.get_or_init(|| {
            let source = WebSource {
                follow_internal_links: true,
                ..WebSource::new(self.sitemap(), Arc::new(self.downloader()))
            };
            let observer: Arc<dyn ProgressTracker> = Arc::new(SavedPagesAlone);
            let mut document = source.read(&observer).unwrap();
            document.details = Details {
                title: "Saved Pages".to_string(),
                author: "ReadKnit".to_string(),
                publisher: "ReadKnit".to_string(),
                lang_code: "en".to_string(),
                description: "Pages of the test sites".to_string(),
            };
            document.identifier = "test_sites".to_string();
            document.date = Date {
                day: 28,
                month: 11,
                year: 2026,
            };
            document
        })
    }
}

/// Renders a section's content as HTML, with its links and images unchanged from the IR.
fn content_html(section: &Section) -> String {
    Html {
        href: &|href| href.to_string(),
        image_src: &image_src_as_is,
    }
    .blocks(&section.blocks)
}

/// Renders a section's content as Markdown, with its links and images unchanged from the IR.
fn content_markdown(section: &Section) -> String {
    let none = std::collections::HashSet::new();
    Markdown {
        href: &|href| href.to_string(),
        linked_anchors: &none,
    }
    .blocks(&section.blocks)
}

/// Returns each section of the book with its display order.
fn in_order(book: &Document) -> Vec<(u16, &Section)> {
    (1..).zip(sections_in_order(book)).collect()
}

fn without_whitespace(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

fn html_text(html: &str) -> String {
    without_whitespace(kuchikikiki::parse_html().one(html).text_contents().as_str())
}

fn html_text_with_alt(html: &str) -> String {
    let doc = kuchikikiki::parse_html().one(html);
    for img in doc.select("img[alt]").unwrap().collect::<Vec<_>>() {
        let alt = img.attributes.borrow().get("alt").unwrap_or_default().to_string();
        img.as_node().insert_before(kuchikikiki::NodeRef::new_text(alt));
    }
    without_whitespace(doc.text_contents().as_str())
}

/// Fails with the position where two texts differ, instead of printing the whole chapter.
fn assert_same_text(actual: &str, expected: &str, what: &str) {
    let actual: Vec<char> = actual.chars().collect();
    let expected: Vec<char> = expected.chars().collect();
    if actual == expected {
        return;
    }
    let at = actual
        .iter()
        .zip(&expected)
        .position(|(a, e)| a != e)
        .unwrap_or(actual.len().min(expected.len()));
    let around = |text: &[char]| -> String { text[at.saturating_sub(60)..text.len().min(at + 60)].iter().collect() };
    panic!(
        "{} differs at character {}:\n  actual:   {}\n  expected: {}",
        what,
        at,
        around(&actual),
        around(&expected)
    );
}

/// Returns whether `heading` is the chapter's title. A contents entry may be numbered ("4.1. What
/// Is a Tally?") when the page's heading is not.
fn is_title_of(heading: &str, chapter: &Section) -> bool {
    let unnumbered = chapter.title.trim_start_matches(|c: char| !c.is_alphabetic());
    without_whitespace(heading).to_lowercase() == without_whitespace(unnumbered).to_lowercase()
}

/// Returns the text of a chapter's page without its title heading.
fn text_without_title_heading(content: &kuchikikiki::NodeRef, chapter: &Section) -> String {
    let title_heading = content
        .select("h1, h2, h3, h4, h5, h6")
        .unwrap()
        .find(|heading| is_title_of(heading.text_contents().as_str(), chapter));
    if let Some(heading) = title_heading {
        heading.as_node().detach();
    }
    // When the page marks its main content exactly once, that content is the chapter
    let all = without_whitespace(content.text_contents().as_str());
    let mains: Vec<String> = content
        .select("main, [role=main]")
        .unwrap()
        .map(|main| without_whitespace(main.text_contents().as_str()))
        .collect();
    match mains.as_slice() {
        [main] if main.len() * 2 >= all.len() => main.clone(),
        _ => all,
    }
}

/// A link from one chapter to a section of another, as the site wrote it.
struct SectionLink {
    from: u16,
    to: u16,
    /// The text of the element that the link's fragment names, ignoring whitespace.
    section_text: String,
}

/// Returns every link between two chapters of the book that names a section, read from the
/// chapters' content and from the pages as the site served them.
fn section_links(site: Site, book: &Document) -> Vec<SectionLink> {
    let chapters = in_order(book);
    let mut links = vec![];
    for (from_order, from) in &chapters {
        let mut hrefs = vec![];
        visit_inlines(&from.blocks, &mut |inline| {
            if let Inline::Link { href, .. } = inline {
                hrefs.push(href.clone());
            }
        });
        for href in hrefs {
            let (page, fragment) = match href.split_once('#') {
                Some((page, fragment)) if !fragment.is_empty() => (page, fragment),
                _ => continue,
            };
            let (to_order, to) = match chapters.iter().find(|(_, c)| c.attribution.source == page) {
                Some((order, to)) if to.attribution.source != from.attribution.source => (*order, *to),
                _ => continue,
            };
            let source = kuchikikiki::parse_html().one(saved_page(site.folder(), page));
            let section = source
                .descendants()
                .find(|node| {
                    node.as_element()
                        .is_some_and(|e| e.attributes.borrow().get("id") == Some(fragment))
                })
                .unwrap_or_else(|| panic!("{} has no element with id {}", page, fragment));
            links.push(SectionLink {
                from: *from_order,
                to: to_order,
                section_text: if is_title_of(section.text_contents().as_str(), to) {
                    // The page's title heading is not in the chapter, because the exporters write
                    // the title. Its id remains as an empty anchor where the heading was.
                    String::new()
                } else {
                    without_whitespace(section.text_contents().as_str())
                },
            });
        }
    }
    links
}

fn markdown_options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH
}

/// Returns the text that a Markdown reader displays, excluding images (their alt text is not part
/// of the page's text either).
fn markdown_text(markdown: &str) -> String {
    let mut text = String::new();
    let mut images = 0;
    for event in Parser::new_ext(markdown, markdown_options()) {
        match event {
            Event::Start(Tag::Image { .. }) => images += 1,
            Event::End(TagEnd::Image) => images -= 1,
            Event::Text(t) | Event::Code(t) if images == 0 => text.push_str(&t),
            _ => {}
        }
    }
    without_whitespace(text.as_str())
}

/// Returns every link and image destination that a Markdown reader finds in the file.
fn markdown_destinations(markdown: &str) -> Vec<String> {
    Parser::new_ext(markdown, markdown_options())
        .filter_map(|event| match event {
            Event::Start(Tag::Link { dest_url, .. }) | Event::Start(Tag::Image { dest_url, .. }) => {
                Some(dest_url.to_string())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn gen_sitemap() {
    let urls = sitemap_from_html_str(SITEMAP_CONTAINER, TUTORIALS_URL);

    assert_eq!(urls.len(), 5);
    assert_eq!(
        urls[0].url,
        "https://www.tutorials.example/3101-building-a-metronome-with-combine"
    );
}

#[test]
fn fetched_book_follows_the_sitemap_and_its_links() {
    for site in SITES {
        let book = site.book();
        let urls = site.sitemap();
        let chapters = sections_in_order(book);

        // The sitemap's pages in order, then the appendix of the kept pages
        // they link to, when there are any
        let listed = &book.sections[..urls.len()];
        assert_eq!(
            listed.iter().map(|c| c.attribution.source.as_str()).collect::<Vec<_>>(),
            urls.iter().map(|u| u.url.as_str()).collect::<Vec<_>>()
        );
        match site {
            Site::Tutorials => {
                let appendix = &book.sections[urls.len()];
                assert_eq!(appendix.attribution.source, "");
                assert_eq!(appendix.sections.len(), 4);
                // Each referenced page is listed in the appendix by its source URL
                for referenced in &appendix.sections {
                    assert!(
                        content_html(appendix).contains(format!("href=\"{}\"", referenced.attribution.source).as_str())
                    );
                }
            }
            // Every kept chapter is in the sitemap already
            Site::Handbook => assert_eq!(book.sections.len(), urls.len()),
        }

        // Images point to the downloaded images, each of which is an asset
        let assets: HashSet<&str> = book.assets.iter().map(|a| a.path.as_str()).collect();
        assert!(book.assets.iter().all(|asset| !asset.data.is_empty()));
        let mut local_images = 0;
        for chapter in &chapters {
            let doc = kuchikikiki::parse_html().one(content_html(chapter).as_str());
            for img in doc.select("img").unwrap() {
                let src = img.attributes.borrow().get("src").unwrap().to_string();
                // Every image of the test sites is downloaded: none remains a remote URL
                assert!(assets.contains(src.as_str()), "{} is not an asset", src);
                local_images += 1;
            }
            // None of the source site's styling remains
            assert!(doc.select("[style]").unwrap().next().is_none());
            for classed in doc.select("[class]").unwrap() {
                let class = classed.attributes.borrow().get("class").unwrap().to_string();
                assert!(class.starts_with("language-"), "unexpected class {}", class);
            }
        }
        assert!(local_images > 0, "{:?} has no image", site);
    }
}

#[test]
fn cleanup_keeps_the_readable_text_in_its_order() {
    // The cleaned chapter must have exactly the text of the readable part of the page before
    // cleanup, in the same order. The exceptions are the heading that repeats its title and the
    // content around the page's main content.
    for site in SITES {
        for chapter in sections_in_order(site.book()) {
            if chapter.attribution.source.is_empty() {
                continue;
            }
            let page = saved_page(site.folder(), chapter.attribution.source.as_str());
            let readable = readable_rs::extract(
                page.as_str(),
                chapter.attribution.source.as_str(),
                readable_rs::ExtractOptions::default(),
            );
            assert_same_text(
                html_text(content_html(chapter).as_str()).as_str(),
                // readable-rs's content as HTML, parsed with the test's own parser
                text_without_title_heading(
                    &kuchikikiki::parse_html().one(readable.content.unwrap().to_string()),
                    chapter,
                )
                .as_str(),
                chapter.title.as_str(),
            );
        }
    }
}

#[test]
fn no_chapter_repeats_its_title_as_a_heading() {
    // The exporters write the title, so the page's own title heading must not follow it
    for site in SITES {
        for chapter in sections_in_order(site.book()) {
            let headings = kuchikikiki::parse_html()
                .one(content_html(chapter).as_str())
                .select("h1, h2, h3, h4, h5, h6")
                .unwrap()
                .map(|heading| heading.text_contents())
                .collect::<Vec<_>>();
            assert!(
                !headings.iter().any(|heading| is_title_of(heading.as_str(), chapter)),
                "{}: {:?}",
                chapter.title,
                headings
            );
        }
    }
}

/// Returns the level of every heading that has an id, keyed by that id.
fn heading_levels(html: &str) -> std::collections::BTreeMap<String, i32> {
    kuchikikiki::parse_html()
        .one(html)
        .select("h1[id], h2[id], h3[id], h4[id], h5[id], h6[id]")
        .unwrap()
        .map(|heading| {
            (
                heading.attributes.borrow().get("id").unwrap().to_string(),
                heading.name.local[1..].parse::<i32>().unwrap(),
            )
        })
        .collect()
}

#[test]
fn chapters_keep_the_outline_of_their_page() {
    // A chapter's own heading is demoted to make room for the book's title, and every heading under
    // it is demoted by the same amount. Sections stay above their sub-sections, as on the page.
    let mut chapters_with_an_outline = 0;
    for chapter in sections_in_order(Site::Handbook.book()) {
        let on_the_page =
            heading_levels(saved_page(Site::Handbook.folder(), chapter.attribution.source.as_str()).as_str());
        let in_the_chapter = heading_levels(content_html(chapter).as_str());
        let steps: BTreeSet<i32> = in_the_chapter
            .iter()
            .filter_map(|(id, level)| on_the_page.get(id).map(|page_level| level - page_level))
            .collect();
        let levels_on_the_page: BTreeSet<&i32> = in_the_chapter.keys().filter_map(|id| on_the_page.get(id)).collect();
        assert_eq!(steps.len(), 1, "{}: {:?}", chapter.title, in_the_chapter);
        if levels_on_the_page.len() > 1 {
            chapters_with_an_outline += 1;
        }
    }
    assert!(chapters_with_an_outline >= 5);
}

/// Returns the text of every code block in the HTML, with its whitespace.
fn code_blocks(html: &str) -> Vec<String> {
    kuchikikiki::parse_html()
        .one(html)
        .select("pre")
        .unwrap()
        .map(|pre| pre.as_node().text_contents())
        .collect()
}

#[test]
fn code_blocks_keep_their_text_exactly() {
    // In code, every space and line break matters, so cleanup and both exports must pass on exactly
    // the content of the readable part of the page
    for site in SITES {
        let book = site.book();
        let out = TempDir::new().unwrap();
        MarkdownFolder.render(book, &(), &mut Disk::at(out.path())).unwrap();
        let files = section_files(book);
        let mut compared = 0;
        for (order, chapter) in in_order(book) {
            if chapter.attribution.source.is_empty() {
                continue;
            }
            let page = saved_page(site.folder(), chapter.attribution.source.as_str());
            let readable = readable_rs::extract(
                page.as_str(),
                chapter.attribution.source.as_str(),
                readable_rs::ExtractOptions::default(),
            );
            let expected = code_blocks(readable.content.unwrap().to_string().as_str());
            assert_eq!(code_blocks(content_html(chapter).as_str()), expected);

            // That is also what the page itself contains: every code block of the chapter is one of
            // the page's, including line breaks
            let on_the_page = code_blocks(page.as_str());
            for block in &expected {
                assert!(
                    on_the_page.contains(block),
                    "{} changed a listing: {:?}",
                    chapter.title,
                    block
                );
            }

            let file = out.path().join(&files[order as usize - 1]);
            let mut fenced: Vec<String> = vec![];
            let mut in_code_block = false;
            for event in Parser::new_ext(std::fs::read_to_string(file).unwrap().as_str(), markdown_options()) {
                match event {
                    Event::Start(Tag::CodeBlock(_)) => {
                        in_code_block = true;
                        fenced.push(String::new());
                    }
                    Event::End(TagEnd::CodeBlock) => in_code_block = false,
                    Event::Text(text) if in_code_block => fenced.last_mut().unwrap().push_str(&text),
                    _ => {}
                }
            }
            // A fence ends its last line; blank lines around the code are not code
            let trimmed = |blocks: &[String]| -> Vec<String> {
                blocks
                    .iter()
                    .map(|block| block.trim_matches('\n').to_string())
                    .filter(|block| !block.trim().is_empty())
                    .collect()
            };
            assert_eq!(trimmed(&fenced), trimmed(&expected), "{}", chapter.title);
            compared += expected.len();
        }
        assert!(compared > 0);
    }
}

#[test]
fn the_handbooks_chapters_link_to_sections_of_each_other() {
    // The anchor checks on the exports below rely on this
    assert!(section_links(Site::Tutorials, Site::Tutorials.book()).is_empty());
    assert!(section_links(Site::Handbook, Site::Handbook.book()).len() >= 5);
}

#[test]
fn markdown_keeps_every_chapters_text() {
    for site in SITES {
        for chapter in sections_in_order(site.book()) {
            let markdown = content_markdown(chapter);
            assert_same_text(
                markdown_text(markdown.as_str()).as_str(),
                html_text(content_html(chapter).as_str()).as_str(),
                chapter.title.as_str(),
            );
        }
    }
}

#[test]
fn markdown_export_is_linked_end_to_end() {
    for site in SITES {
        let book = site.book();
        let out = TempDir::new().unwrap();
        let exported = MarkdownFolder.render(book, &(), &mut Disk::at(out.path())).unwrap();
        assert_eq!(exported.paths, [out.path().to_str().unwrap()]);
        let read = |file: &str| std::fs::read_to_string(out.path().join(file)).unwrap();

        let chapters = in_order(book);
        let files = section_files(book);
        let mut on_disk: Vec<String> = std::fs::read_dir(out.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_str().unwrap().to_string())
            .filter(|name| name.ends_with(".md") && name != "README.md")
            .collect();
        on_disk.sort();
        assert_eq!(on_disk, files);

        // The index links every chapter, in reading order
        assert_eq!(markdown_destinations(read("README.md").as_str()), files);

        let mut links_between_chapters = 0;
        let mut images = 0;
        // (from, to, the text of the line a link's anchor sits on)
        let mut landed: BTreeSet<(u16, u16, String)> = BTreeSet::new();
        for (file, (order, chapter)) in files.iter().zip(&chapters) {
            for destination in markdown_destinations(read(file).as_str()) {
                if destination.contains("://") || destination.starts_with("mailto:") {
                    // No link to a page of the book may point outside the book
                    let page = destination.split('#').next().unwrap();
                    assert!(
                        chapters.iter().all(|(_, c)| c.attribution.source != page)
                            || page == chapter.attribution.source,
                        "{} links out to {}, which is a chapter",
                        file,
                        destination
                    );
                    continue;
                }
                let (target, anchor) = destination.split_once('#').unwrap_or((destination.as_str(), ""));
                let target_file = if target.is_empty() { file } else { target };
                assert!(
                    out.path().join(target_file).is_file(),
                    "{} links to missing {}",
                    file,
                    destination
                );
                let to = files.iter().position(|f| *f == target_file);
                match to {
                    Some(to) if files[to] != *file => {
                        links_between_chapters += 1;
                        if !anchor.is_empty() {
                            let marker = format!("<a id=\"{}\"></a>", anchor);
                            let target_markdown = read(target_file);
                            let line = target_markdown
                                .lines()
                                .find(|line| line.contains(marker.as_str()))
                                .unwrap_or_else(|| {
                                    panic!("{} links to {}, which has no such anchor", file, destination)
                                });
                            landed.insert((*order, chapters[to].0, markdown_text(line)));
                        }
                    }
                    Some(_) => {}
                    None if target_file == "README.md" => {}
                    None => images += 1,
                }
            }
        }

        // Each link to a section points to the line of that section
        let expected: BTreeSet<(u16, u16, String)> = section_links(site, book)
            .into_iter()
            .map(|link| (link.from, link.to, link.section_text))
            .collect();
        assert_eq!(landed, expected, "{:?}", site);

        match site {
            Site::Tutorials => {
                assert!(links_between_chapters > 0);
                assert!(images > 0);
                // The site marks its Swift code blocks, and the fences keep that language
                assert!(files.iter().any(|file| read(file).contains("\n```swift\n")));
            }
            Site::Handbook => {
                assert!(links_between_chapters >= expected.len());
                assert!(files.iter().any(|file| read(file).contains("\n```rust\n")));
            }
        }
    }
}

#[test]
fn epub_export_is_linked_end_to_end() {
    for site in SITES {
        let book = site.book();
        let out = TempDir::new().unwrap();
        let epub_path = out.path().join("book.epub");
        let epub = Epub {
            package: EpubPackage {
                css: String::new(),
                cover: Some(cover_from_file(concat!(env!("READKNIT_FIXTURES"), "/test_book/images/book.png")).unwrap()),
            },
        };
        let exported = save(&epub, book, &epub_path);
        assert_eq!(exported.paths, [epub_path.to_str().unwrap()]);
        let chapter_files = chapter_paths(book);

        let mut epub = zip::ZipArchive::new(std::fs::File::open(&epub_path).unwrap()).unwrap();
        let names: HashSet<String> = epub.file_names().map(String::from).collect();
        let chapters = in_order(book);
        let opf = std::io::read_to_string(epub.by_name("content.opf").unwrap()).unwrap();

        let mut links_between_chapters = 0;
        let mut landed: BTreeSet<(u16, u16, String)> = BTreeSet::new();
        for (order, _) in &chapters {
            let name = chapter_files[*order as usize - 1].clone();
            let xhtml = std::io::read_to_string(epub.by_name(name.as_str()).unwrap()).unwrap();
            assert!(opf.contains(format!("href=\"{}\"", name).as_str()));

            let doc = kuchikikiki::parse_html().one(xhtml.as_str());
            for stylesheet in doc.select("link[rel=stylesheet]").unwrap() {
                let href = stylesheet.attributes.borrow().get("href").unwrap().to_string();
                assert!(names.contains(href.trim_start_matches("../")), "{}", href);
            }
            for img in doc.select("img").unwrap() {
                let src = img.attributes.borrow().get("src").unwrap().to_string();
                if !src.contains("://") {
                    assert!(names.contains(src.trim_start_matches("../")), "{}", src);
                }
            }
            for a in doc.select("a[href]").unwrap() {
                let href = a.attributes.borrow().get("href").unwrap().to_string();
                if href.contains("://") || href.starts_with('#') || href.starts_with("mailto:") {
                    continue;
                }
                let (target, anchor) = href.split_once('#').unwrap_or((href.as_str(), ""));
                let target_name = format!("Texts/{}", target);
                let (to, _) = chapters
                    .iter()
                    .find(|(to, _)| chapter_files[*to as usize - 1] == target_name)
                    .unwrap_or_else(|| panic!("{} links to {}", name, href));
                links_between_chapters += 1;
                if !anchor.is_empty() {
                    let target_xhtml = std::io::read_to_string(epub.by_name(target_name.as_str()).unwrap()).unwrap();
                    let target_doc = kuchikikiki::parse_html().one(target_xhtml.as_str());
                    let section = target_doc
                        .select_first(format!("[id=\"{}\"]", anchor).as_str())
                        .unwrap_or_else(|_| panic!("{} links to {}, which has no such id", name, href));
                    landed.insert((
                        *order,
                        *to,
                        without_whitespace(section.as_node().text_contents().as_str()),
                    ));
                }
            }
        }

        // Each link to a section points to that section
        let expected: BTreeSet<(u16, u16, String)> = section_links(site, book)
            .into_iter()
            .map(|link| (link.from, link.to, link.section_text))
            .collect();
        assert_eq!(landed, expected, "{:?}", site);
        assert!(links_between_chapters > 0);

        assert_valid_epub(&epub_path);
    }
}

#[test]
fn jsonl_records_are_the_chapters_in_reading_order() {
    let book = Site::Tutorials.book();
    let out = TempDir::new().unwrap();
    let jsonl_path = out.path().join("book.jsonl");
    save(&Jsonl, book, &jsonl_path);

    let jsonl = std::fs::read_to_string(&jsonl_path).unwrap();
    let records: Vec<serde_json::Value> = jsonl.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let chapters = in_order(book);
    assert_eq!(records.len(), chapters.len());
    for (record, (order, chapter)) in records.iter().zip(chapters) {
        assert_eq!(record["display_order"], order);
        assert_eq!(record["source_url"], chapter.attribution.source);
        assert_eq!(record["html"], content_html(chapter));
        assert_same_text(
            without_whitespace(record["text"].as_str().unwrap()).as_str(),
            html_text_with_alt(content_html(chapter).as_str()).as_str(),
            chapter.title.as_str(),
        );
    }
}

/// Returns the formulas of `blocks` in reading order, as their TeX.
fn formulas(blocks: &[Block]) -> Vec<String> {
    let mut found = vec![];
    visit_inlines(blocks, &mut |inline| {
        if let Inline::Math { tex, .. } = inline {
            found.push(tex.clone());
        }
    });
    found
}

#[test]
fn formulas_drawn_by_a_script_are_read_as_math_and_every_format_shows_them() {
    let urls = vec![UrlDesc {
        url: MATHJAX_4_NOTE.to_string(),
        ..Default::default()
    }];
    let downloader = Arc::new(DownloaderFromLocalCache {
        site: FORMULAS,
        latency: Duration::ZERO,
    });
    let source = WebSource {
        jobs: 1,
        ..WebSource::new(urls, downloader)
    };
    let observer: Arc<dyn ProgressTracker> = Arc::new(SavedPagesAlone);
    let mut book = source.read(&observer).unwrap();
    book.details.title = "Splitting a Batch".to_string();
    book.identifier = "math".to_string();
    book.date = Date {
        day: 30,
        month: 11,
        year: 2026,
    };
    let chapter = &book.sections[0];

    // The note's table: its header and first column are formulas
    let table = chapter
        .blocks
        .iter()
        .find_map(|block| match &block.kind {
            BlockKind::Table { rows, .. } if inlines_text(&rows[0][0].content) == "Worker" => Some(rows),
            _ => None,
        })
        .expect("the note's table of workers");
    let cells: Vec<String> = table.iter().map(|row| inlines_text(&row[0].content)).collect();
    assert_eq!(cells, ["Worker", "W₀", "W₁", "W₂"]);
    assert_eq!(inlines_text(&table[0][1].content), "B₀ on W₀");
    let block = Block::new(BlockKind::Paragraph {
        content: table[0][1].content.clone(),
    });
    assert_eq!(formulas(&[block]), ["B_0", "W_0"]);
    assert_eq!(formulas(&chapter.blocks).len(), 41);

    // The EPUB contains MathML, declares it, and passes EPUBCheck
    let out = TempDir::new().unwrap();
    let epub_path = out.path().join("book.epub");
    let epub = Epub {
        package: EpubPackage {
            css: String::new(),
            cover: None,
        },
    };
    save(&epub, &book, &epub_path);
    let mut zipped = zip::ZipArchive::new(std::fs::File::open(&epub_path).unwrap()).unwrap();
    let opf = std::io::read_to_string(zipped.by_name("content.opf").unwrap()).unwrap();
    assert!(opf.contains(r#"href="Texts/file-1.html" media-type="application/xhtml+xml" properties="mathml""#));
    let xhtml = std::io::read_to_string(zipped.by_name("Texts/file-1.html").unwrap()).unwrap();
    assert!(xhtml.contains(
        r#"<math xmlns="http://www.w3.org/1998/Math/MathML" alttext="B_0"><msub><mi>B</mi><mn>0</mn></msub></math>"#
    ));
    assert_valid_epub(&epub_path);

    // Markdown writes the TeX of its math, and the corpus writes the nearest text
    let markdown = content_markdown(chapter);
    assert!(markdown.contains("| $B_0$ on $W_0$ |"), "{}", markdown);
    assert!(plain_text(&chapter.blocks).contains("B₀ on W₀"));
}

#[test]
fn chunks_export_preserves_structure_citations_and_image_descriptions_within_token_budget() {
    for site in SITES {
        let book = site.book();
        let out = TempDir::new().unwrap();
        let chunks_path = out.path().join("chunks.jsonl");
        let tokenizer = rknit_plugins::chunks::HeuristicTokenizer;
        let config = rknit_plugins::chunks::ChunkConfig {
            max_tokens: 180,
            overlap_tokens: 24,
            prepend_heading_path: true,
            include_image_alt: true,
        };
        let exported = save(
            &rknit_plugins::chunks::Chunks::new(config.clone(), &tokenizer),
            book,
            &chunks_path,
        );
        assert_eq!(exported.paths, [chunks_path.to_str().unwrap()]);

        let raw = std::fs::read_to_string(&chunks_path).unwrap();
        let chunks: Vec<rknit_plugins::chunks::Chunk> =
            raw.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert!(!chunks.is_empty());

        for (idx, chunk) in chunks.iter().enumerate() {
            assert_eq!(chunk.chunk_index, idx);
            assert!(
                chunk.token_count <= config.max_tokens,
                "chunk {} exceeded max_tokens ({} > {})",
                chunk.chunk_id,
                chunk.token_count,
                config.max_tokens
            );
            assert!(chunk.text_token_count <= config.max_tokens);
            assert_eq!(chunk.tokenizer, "heuristic");
            assert!(!chunk.heading_path.is_empty());
        }

        // At least one chunk carries downloaded image asset metadata + inline alt description
        assert!(chunks.iter().any(|c| {
            c.images
                .iter()
                .any(|img| img.src.starts_with("Images/") && !img.alt.is_empty() && c.text.contains(&img.alt))
        }));
    }
}

#[test]
fn the_plugins_a_client_registers_export_alone_and_all_together_end_to_end() {
    for site in SITES {
        let book = site.book();
        let cover = cover_from_file(concat!(env!("READKNIT_FIXTURES"), "/test_book/images/book.png")).unwrap();
        let registered = plugins(Settings {
            cover: Some(cover),
            ..Settings::default()
        });
        let ids: Vec<String> = registered.iter().map(|(_, plugin)| plugin.metadata().id).collect();
        assert_eq!(
            ids,
            ["epub", "markdown", "jsonl", "chunks", "obsidian", "textpack", "logseq", "roam", "notion", "html"]
        );
        for (_, plugin) in &registered {
            assert_eq!(plugin.metadata().check().map_err(|error| error.cause), Ok(()));
        }
        assert!(plugin_named(&registered, "asciidoc").is_none());

        // A plugin that writes one file exports it under the name the plugin gave it
        let single_html = rknit_core::export(book, plugin_named(&registered, "html").unwrap(), &()).unwrap();
        assert_eq!(single_html.filename, "Saved Pages.html");
        let html_str = std::str::from_utf8(&single_html.bytes).unwrap();
        assert!(html_str.contains("data:image/"));

        // A plugin that writes several files exports them zipped in a folder named after the book.
        // The zip is named after the book and the plugin.
        let markdown = rknit_core::export(book, plugin_named(&registered, "markdown").unwrap(), &()).unwrap();
        assert_eq!(markdown.filename, "Saved Pages.markdown.zip");
        let zipped = zip::ZipArchive::new(std::io::Cursor::new(&markdown.bytes)).unwrap();
        assert!(zipped.file_names().any(|name| name == "Saved Pages/README.md"));

        // All ten together are one `.zip`, each in its group's folder
        let exporting: Vec<Exporting> = registered
            .iter()
            .map(|(group, plugin)| Exporting {
                plugin: plugin.as_ref(),
                capabilities: &(),
                folder: group.folder_name(),
            })
            .collect();
        let all = rknit_core::export_together(book, &exporting, true).unwrap();
        assert_eq!(all.filename, "Saved Pages-all-formats.zip");
        assert_eq!(
            rknit_core::export_together(book, &exporting[..2], false)
                .unwrap()
                .filename,
            "Saved Pages-export.zip"
        );
        assert_eq!(
            all,
            rknit_core::export_together(book, &exporting, true).unwrap(),
            "the same bytes for the same book"
        );

        let zip = zip::ZipArchive::new(std::io::Cursor::new(&all.bytes)).unwrap();
        let names: HashSet<String> = zip.file_names().map(String::from).collect();
        assert!(names.contains("reading/Saved Pages.epub"));
        assert!(names.contains("reading/markdown/README.md"));
        assert!(names.contains("embedding/Saved Pages.jsonl"));
        assert!(names.contains("embedding/Saved Pages.chunks.jsonl"));
        assert!(names.contains("pkb/obsidian/_Index.md"));
        assert!(names.contains("pkb/Saved Pages.textpack"));
        assert!(names.contains("pkb/logseq/pages/Saved Pages.md"));
        assert!(names.contains("pkb/Saved Pages.roam.json"));
        assert!(names.contains("cloud-docs/Saved Pages.notion.zip"));
        assert!(names.contains("cloud-docs/Saved Pages.html"));
    }
}
