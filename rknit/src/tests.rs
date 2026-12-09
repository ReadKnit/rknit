//! Tests of the program as it is run: command lines are parsed and run
//! against their own library in a temporary folder, with the handbook
//! fixture instead of the network.

#[path = "../../fixtures/test_sites.rs"]
#[allow(dead_code)]
mod test_sites;

use super::*;
use rknit_core::contract::safe_export_stem;
use rknit_core::contract::ErrorCode;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tempfile::TempDir;
use test_sites::*;

/// The handbook's contents page, which the fixture includes with its chapters.
const CONTENTS: &str = "https://handbook.example/book/toc.html";

fn saved_book() -> DownloaderFromLocalCache {
    DownloaderFromLocalCache {
        site: HANDBOOK,
        latency: Duration::ZERO,
    }
}

/// Returns the URL of a page of the handbook.
fn handbook(page: &str) -> String {
    format!("{}{}", HANDBOOK_URL, page)
}

/// Serves the handbook with one page that fails with `code` while `fails`
/// is set.
struct OnePageFails {
    page: String,
    code: ErrorCode,
    fails: AtomicBool,
}

impl OnePageFails {
    fn new(page: &str, code: ErrorCode) -> Arc<OnePageFails> {
        Arc::new(OnePageFails {
            page: handbook(page),
            code,
            fails: AtomicBool::new(true),
        })
    }
}

impl Downloader for OnePageFails {
    fn download_url_content_as_string(&self, url: &str) -> Result<String> {
        if url == self.page && self.fails.load(Ordering::Relaxed) {
            return Err(Error::with_details(format!("{} does not answer", url), self.code));
        }
        saved_book().download_url_content_as_string(url)
    }

    fn is_html_url(&self, url: &str) -> Result<bool> {
        saved_book().is_html_url(url)
    }

    fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
        saved_book().download_url_content(url)
    }
}

/// A temporary folder for one test, with the library that the test's
/// commands use.
struct Shelf(TempDir);

impl Shelf {
    fn new() -> Shelf {
        Shelf(TempDir::new().unwrap())
    }

    /// Returns the path of a file in the folder.
    fn file(&self, name: &str) -> String {
        self.0.path().join(name).to_str().unwrap().to_string()
    }

    fn library(&self) -> Library {
        Library::open(&self.file("library.sqlite")).unwrap()
    }

    /// Runs `rknit` with `arguments` on this library, with the handbook as the
    /// network, and returns what it prints on stdout.
    fn rknit(&self, arguments: &[&str]) -> Result<String> {
        self.readknit_through(Arc::new(saved_book()), arguments)
    }

    /// Does the same, with downloads going through `downloader`.
    fn readknit_through(&self, downloader: Arc<dyn Downloader>, arguments: &[&str]) -> Result<String> {
        let library = self.file("library.sqlite");
        let command_line = ["readknit", "--library", library.as_str()]
            .into_iter()
            .chain(arguments.iter().copied());
        let cli = Cli::try_parse_from(command_line).map_err(|e| Error::new(e.to_string()))?;
        let mut out = vec![];
        run(cli, downloader, &mut out)?;
        Ok(String::from_utf8(out).unwrap())
    }

    /// Fetches the pages of the handbook's contents page into a new book: the
    /// eight chapters that the fixture includes, nested as the contents page
    /// nests them. The pages that the fixture does not include are excluded
    /// (`not_kept`).
    fn fetch_the_book(&self, flags: &[&str]) -> i64 {
        let not_kept: Vec<String> = not_kept()
            .into_iter()
            .flat_map(|page| ["--exclude".to_string(), page])
            .collect();
        let not_kept: Vec<&str> = not_kept.iter().map(String::as_str).collect();
        let fetched = self
            .rknit(&[&["fetch", CONTENTS, "--toc", "1"], not_kept.as_slice(), flags].concat())
            .unwrap();
        fetched.trim().parse().unwrap()
    }
}

/// Returns the pages that the handbook's contents page lists but the
/// fixture does not include, in the page's order. A fetch keeps an
/// unreadable page in its position, so a test of the book's chapters excludes
/// these pages, as a user would by unchecking them.
fn not_kept() -> Vec<String> {
    fn addresses(urls: &[UrlDesc], into: &mut Vec<String>) {
        for url in urls {
            into.push(url.url.clone());
            addresses(&url.sub_urls, into);
        }
    }
    let mut listed = vec![];
    addresses(
        &discover_toc(&saved_page(HANDBOOK, CONTENTS), CONTENTS, &saved_book())
            .remove(0)
            .urls,
        &mut listed,
    );
    let kept: Vec<String> = HANDBOOK_CHAPTERS.iter().map(|page| handbook(page)).collect();
    listed.into_iter().filter(|page| !kept.contains(page)).collect()
}

/// Returns the URL each section was read from, in reading order.
fn sources(sections: &[OutlineSection]) -> Vec<String> {
    sections
        .iter()
        .flat_map(|section| std::iter::once(section.source_url.clone()).chain(sources(&section.sections)))
        .collect()
}

#[test]
fn toc_lists_the_tables_of_contents_of_a_page_with_how_many_pages_each_has() {
    let shelf = Shelf::new();
    let proposed = discover_toc(&saved_page(HANDBOOK, CONTENTS), CONTENTS, &saved_book());

    let listed = shelf.rknit(&["toc", CONTENTS]).unwrap();

    assert_eq!(
        listed.lines().collect::<Vec<_>>(),
        [format!(
            "1. {} (navigation, {} pages)",
            proposed[0].label, proposed[0].url_count
        )]
    );
    // With its pages: chapter 4 contains its sections.
    let with_pages = shelf.rknit(&["toc", CONTENTS, "--pages"]).unwrap();
    assert_eq!(with_pages.lines().count(), 1 + proposed[0].url_count as usize);
    assert!(
        with_pages.contains(&format!(
            "\n  4. Understanding Tallies  {}\n    4.1. What Is a Tally?  {}\n",
            handbook("ch04-00-understanding-tallies.html"),
            handbook("ch04-01-what-is-a-tally.html")
        )),
        "{}",
        with_pages
    );
}

#[test]
fn a_fetched_book_is_what_its_first_page_says_unless_a_flag_says_otherwise() {
    let shelf = Shelf::new();
    let pages = [handbook(HANDBOOK_CHAPTERS[0]), handbook(HANDBOOK_CHAPTERS[1])];

    let id: i64 = shelf
        .rknit(&["fetch", &pages[0], &pages[1]])
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let said: i64 = shelf
        .rknit(&[
            "fetch",
            &pages[0],
            &pages[1],
            "--title",
            "Tallies",
            "--lang",
            "nl",
            "--publisher",
            "A Shelf",
        ])
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let library = shelf.library();
    let details = library.summary(id).unwrap().details;
    assert_eq!(
        (
            details.title.as_str(),
            details.lang_code.as_str(),
            details.publisher.as_str()
        ),
        ("Understanding Tallies - The Tally Handbook", "en", "handbook.example")
    );
    let details = library.summary(said).unwrap().details;
    assert_eq!(
        (
            details.title.as_str(),
            details.lang_code.as_str(),
            details.publisher.as_str()
        ),
        ("Tallies", "nl", "A Shelf")
    );
    assert_eq!(sources(&library.outline(said).unwrap().sections), pages);
}

#[test]
fn fetch_of_a_table_of_contents_leaves_out_the_excluded_pages_and_keeps_where_the_book_came_from() {
    let shelf = Shelf::new();
    let excluded = handbook("ch08-02-labels.html");
    let contents = discover_toc(&saved_page(HANDBOOK, CONTENTS), CONTENTS, &saved_book()).remove(0);

    let id = shelf.fetch_the_book(&["--exclude", &excluded]);

    let library = shelf.library();
    let kept: Vec<String> = HANDBOOK_CHAPTERS
        .iter()
        .map(|page| handbook(page))
        .filter(|page| *page != excluded)
        .collect();
    assert_eq!(sources(&library.outline(id).unwrap().sections), kept);
    assert_eq!(
        Origin::of(&library.summary(id).unwrap().source).unwrap(),
        Origin {
            address: CONTENTS.to_string(),
            toc: "navigation".to_string(),
            toc_label: contents.label,
            excluded: not_kept().into_iter().chain([excluded]).collect(),
            ..Default::default()
        }
    );
}

#[test]
fn list_and_show_print_a_book_and_its_numbered_outline() {
    let shelf = Shelf::new();
    let id = shelf.fetch_the_book(&["--title", "The Tally Handbook"]);
    let outline = shelf.library().outline(id).unwrap();
    let chapter_4 = &outline.sections[0];

    assert_eq!(
        shelf.rknit(&["list"]).unwrap(),
        format!("{:>4}  The Tally Handbook (8 sections)\n", id)
    );
    let shown = shelf.rknit(&["show", &id.to_string()]).unwrap();
    assert!(shown.contains("Title:        The Tally Handbook\n"), "{}", shown);
    assert!(shown.contains(&format!("From:         {}\n", CONTENTS)), "{}", shown);
    assert!(shown.contains("Nothing is missing\n"), "{}", shown);
    // A section nested in a chapter is indented under it.
    assert!(
        shown.contains(&format!(
            "\n   1  {}\n   2    {}\n",
            chapter_4.title, chapter_4.sections[0].title
        )),
        "{}",
        shown
    );

    // As JSON, with the engine's field names.
    let listed: serde_json::Value = serde_json::from_str(&shelf.rknit(&["list", "--json"]).unwrap()).unwrap();
    assert_eq!(listed[0]["id"], id);
    assert_eq!(listed[0]["title"], "The Tally Handbook");
    assert_eq!(listed[0]["lang_code"], "en");
    assert_eq!(listed[0]["section_count"], 8);
    assert_eq!(listed[0]["missing"], json!([]));
    let shown: serde_json::Value =
        serde_json::from_str(&shelf.rknit(&["show", &id.to_string(), "--json"]).unwrap()).unwrap();
    assert_eq!(shown["title"], "The Tally Handbook");
    assert_eq!(Origin::of(shown["source"].as_str().unwrap()).unwrap().address, CONTENTS);
    assert_eq!(shown["sections"][0]["display_order"], 1);
    assert_eq!(shown["sections"][0]["sections"][0]["display_order"], 2);
    assert_eq!(
        shown["sections"][0]["sections"][0]["source_url"],
        handbook("ch04-01-what-is-a-tally.html")
    );
}

#[test]
fn read_prints_one_section_as_markdown() {
    let shelf = Shelf::new();
    let id = shelf.fetch_the_book(&[]).to_string();
    let library = shelf.library();
    let titles: Vec<String> = (1..=2)
        .map(|section| library.section(id.parse().unwrap(), section).unwrap().title)
        .collect();

    let read = shelf.rknit(&["read", &id, "2"]).unwrap();

    assert!(
        read.starts_with(&format!("# {}\n\n", escape_text(&titles[1]))),
        "{}",
        &read[..200]
    );
    // The chapter's own text and code listings, from start to end, and nothing
    // from the previous chapter.
    assert!(read.contains("A *tally* is a list of labels"));
    assert!(read.contains("\n```rust\n"));
    assert!(read.contains("you can never use one after it has been freed."));
    assert!(!read.contains(&format!("# {}\n", escape_text(&titles[0]))));

    assert_eq!(
        shelf.rknit(&["read", &id, "9"]).unwrap_err().cause,
        format!("Document {} has no section 9", id)
    );
    assert_eq!(
        shelf.rknit(&["read", "99", "1"]).unwrap_err().cause,
        "The library has no document 99"
    );
}

#[test]
fn search_lists_the_sections_that_say_every_word_with_their_book_and_number_and_where_they_say_them() {
    let shelf = Shelf::new();
    let id = shelf.fetch_the_book(&["--title", "The Tally Handbook"]);
    let library = shelf.library();
    let titled = |section: u16| {
        format!(
            "{:>4} {:>4}  The Tally Handbook: {}",
            id,
            section,
            library.section(id, section).unwrap().title
        )
    };

    let found = shelf.rknit(&["search", "borrow"]).unwrap();

    // Chapter 4.2, whose title contains the word, comes before the chapters
    // where only the text contains it. Under each is its excerpt, with the match marked.
    let lines: Vec<&str> = found.lines().collect();
    assert_eq!(lines[0], titled(3), "{}", found);
    for excerpt in lines.iter().skip(1).step_by(2) {
        assert!(excerpt.starts_with(&" ".repeat(11)), "{}", found);
        assert!(excerpt.to_lowercase().contains("**borrow**"), "{}", found);
    }
    // The query is every word given, whether passed as separate arguments or as one.
    let both = shelf.rknit(&["search", "borrow", "window"]).unwrap();
    assert_eq!(both, shelf.rknit(&["search", "borrow window"]).unwrap());
    assert_eq!(both.lines().next().unwrap(), titled(4), "{}", both);
    assert!(both.lines().count() < lines.len(), "{}", both);

    // As JSON, with the engine's field names, and at most --limit results.
    let first: serde_json::Value =
        serde_json::from_str(&shelf.rknit(&["search", "borrow", "--limit", "1", "--json"]).unwrap()).unwrap();
    assert_eq!(first.as_array().unwrap().len(), 1);
    assert_eq!(first[0]["document_id"], id);
    assert_eq!(first[0]["display_order"], 3);
    assert!(first[0]["excerpt"]
        .as_array()
        .unwrap()
        .iter()
        .any(|part| part["matched"] == true));

    assert_eq!(shelf.rknit(&["search", "no", "such", "wordsanywhere"]).unwrap(), "");
    assert!(shelf.rknit(&["search"]).is_err());
}

#[test]
fn export_writes_a_book_in_each_format() {
    let shelf = Shelf::new();
    let id = shelf.fetch_the_book(&[]).to_string();
    let cover = concat!(env!("READKNIT_FIXTURES"), "/test_book/images/book.png");
    let (epub, css, markdown, jsonl) = (
        shelf.file("book.epub"),
        shelf.file("book.css"),
        shelf.file("book.zip"),
        shelf.file("book.jsonl"),
    );
    std::fs::write(&css, "p { text-indent: 1em; }").unwrap();

    let written = shelf
        .rknit(&["export", &id, "--epub", &epub, "--cover", cover, "--css", &css])
        .unwrap();
    assert_eq!(written.trim(), epub);
    assert_valid_epub(Path::new(&epub));

    // A multi-file format is one .zip of a folder named after the book.
    shelf.rknit(&["export", &id, "--markdown", &markdown]).unwrap();
    let shown: serde_json::Value = serde_json::from_str(&shelf.rknit(&["show", &id, "--json"]).unwrap()).unwrap();
    let folder = safe_export_stem(shown["title"].as_str().unwrap());
    assert!(zip_entries(&markdown).contains(&format!("{}/README.md", folder)));

    shelf.rknit(&["export", &id, "--jsonl", &jsonl]).unwrap();
    assert_eq!(std::fs::read_to_string(&jsonl).unwrap().lines().count(), 8);

    // Chunks export with default heuristic tokenizer and with a local runtime tokenizer.json
    let chunks_file = shelf.file("chunks.jsonl");
    let custom_tok = shelf.file("custom-tokenizer.json");
    std::fs::write(
        &custom_tok,
        r#"{"normalizer":{"type":"BertNormalizer","lowercase":true},"pre_tokenizer":{"type":"BertPreTokenizer"},"model":{"type":"WordPiece","vocab":{"[UNK]":0,"tally":1,"tallies":2,"the":3,"is":4,"a":5,"list":6}}}"#,
    )
    .unwrap();
    let written_chunks = shelf
        .rknit(&[
            "export",
            &id,
            "--chunks",
            &chunks_file,
            "--tokenizer",
            &custom_tok,
            "--max-tokens",
            "90",
            "--overlap-tokens",
            "12",
        ])
        .unwrap();
    assert_eq!(written_chunks.trim(), chunks_file);
    let parsed_chunks: Vec<serde_json::Value> = std::fs::read_to_string(&chunks_file)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(parsed_chunks.len() >= 8);
    assert!(parsed_chunks.iter().all(|c| c["token_count"].as_u64().unwrap() <= 90));
    assert_eq!(parsed_chunks[0]["tokenizer"], "custom-tokenizer");

    let listed_toks: serde_json::Value =
        serde_json::from_str(&shelf.rknit(&["tokenizers", "--json"]).unwrap()).unwrap();
    assert!(listed_toks.as_array().unwrap().iter().any(|p| p["id"] == "cl100k_base"));
    // An in-memory library has no folder to store a tokenizer in.
    let nowhere = Cli::try_parse_from([
        "readknit",
        "--library",
        ":memory:",
        "tokenizers",
        "--pull",
        "cl100k_base",
    ])
    .unwrap();
    assert_eq!(
        run(nowhere, Arc::new(saved_book()), &mut vec![]).unwrap_err().cause,
        "No folder to keep the tokenizer in: the library :memory: is no file with a folder beside it"
    );

    // PKB and Cloud Doc exports
    let (obsidian, textpack, logseq, roam, notion, html) = (
        shelf.file("obsidian.zip"),
        shelf.file("book.textpack"),
        shelf.file("logseq.zip"),
        shelf.file("book.roam.json"),
        shelf.file("book.notion.zip"),
        shelf.file("book.html"),
    );
    shelf.rknit(&["export", &id, "--obsidian", &obsidian]).unwrap();
    assert!(zip_entries(&obsidian).contains(&format!("{}/_Index.md", folder)));

    shelf.rknit(&["export", &id, "--textpack", &textpack]).unwrap();
    assert!(Path::new(&textpack).is_file());

    shelf.rknit(&["export", &id, "--logseq", &logseq]).unwrap();
    assert!(zip_entries(&logseq)
        .iter()
        .any(|e| e.starts_with(&format!("{}/pages/", folder))));

    shelf.rknit(&["export", &id, "--roam", &roam]).unwrap();
    assert!(std::fs::read_to_string(&roam).unwrap().starts_with('['));

    shelf.rknit(&["export", &id, "--notion", &notion]).unwrap();
    assert!(Path::new(&notion).is_file());

    shelf.rknit(&["export", &id, "--html", &html]).unwrap();
    assert!(std::fs::read_to_string(&html)
        .unwrap()
        .contains("data:image/svg+xml;base64,"));

    // Only one format at a time, and format-specific flags are rejected with other formats.
    assert!(shelf
        .rknit(&["export", &id, "--epub", &epub, "--jsonl", &jsonl])
        .is_err());
    assert!(shelf
        .rknit(&["export", &id, "--epub", &epub, "--chunks", &chunks_file])
        .is_err());
    assert!(shelf.rknit(&["export", &id]).is_err());
    assert!(shelf
        .rknit(&["export", &id, "--markdown", &markdown, "--cover", cover])
        .is_err());
    assert!(shelf
        .rknit(&["export", &id, "--jsonl", &jsonl, "--max-tokens", "128"])
        .is_err());
}

#[test]
fn a_page_that_failed_for_a_reason_of_the_moment_is_missing_until_retry_reads_it() {
    let shelf = Shelf::new();
    let site = OnePageFails::new(HANDBOOK_CHAPTERS[1], ErrorCode::Transient);
    let pages = [handbook(HANDBOOK_CHAPTERS[0]), handbook(HANDBOOK_CHAPTERS[1])];

    let id = shelf
        .readknit_through(site.clone(), &["fetch", &pages[0], &pages[1]])
        .unwrap();
    let id = id.trim();
    let shown = shelf.rknit(&["show", id]).unwrap();
    assert!(
        shown.contains(&format!("Missing page {}: {} does not answer\n", pages[1], pages[1])),
        "{}",
        shown
    );
    // The page keeps its position, as an empty section.
    assert_eq!(
        shelf.rknit(&["read", id, "2"]).unwrap(),
        format!("# {}\n", escape_text(&pages[1]))
    );

    site.fails.store(false, Ordering::Relaxed);
    assert_eq!(
        shelf.readknit_through(site, &["retry", id]).unwrap(),
        "Nothing is missing\n"
    );

    assert!(shelf.library().summary(id.parse().unwrap()).unwrap().missing.is_empty());
    assert!(shelf.rknit(&["read", id, "2"]).unwrap().contains("\n```rust\n"));
}

#[test]
fn refetch_fetches_the_pages_of_a_book_again_in_its_place() {
    let shelf = Shelf::new();
    // A chapter that the site does not have on the first fetch is an empty
    // section in its position, listed as missing with the reason.
    let site = OnePageFails::new("ch15-02-merging.html", ErrorCode::ContentNotFound);
    let fetched = shelf
        .readknit_through(
            site.clone(),
            &["fetch", CONTENTS, "--toc", "1", "--title", "The Tally Handbook"],
        )
        .unwrap();
    let id: i64 = fetched.trim().parse().unwrap();
    let before = shelf.library().summary(id).unwrap();
    let merging = handbook("ch15-02-merging.html");
    assert!(before
        .missing
        .iter()
        .any(|item| item.address == merging && item.reason == format!("{} does not answer", merging)));
    let listed = not_kept().len() + HANDBOOK_CHAPTERS.len();
    assert_eq!(before.section_count as usize, listed);

    site.fails.store(false, Ordering::Relaxed);
    assert_eq!(
        shelf.readknit_through(site, &["refetch", &id.to_string()]).unwrap(),
        format!("{}\n", id)
    );

    let library = shelf.library();
    let after = library.summary(id).unwrap();
    assert_eq!(library.documents().unwrap().len(), 1);
    assert_eq!((&after.details, &after.source), (&before.details, &before.source));
    assert_eq!(after.section_count as usize, listed);
    // It is read now and no longer missing. The pages that the fixture does not include still are.
    assert!(!after.missing.iter().any(|item| item.address == merging));
    let read: Vec<String> = sources(&library.outline(id).unwrap().sections)
        .into_iter()
        .filter(|page| !after.missing.iter().any(|item| item.address == *page))
        .collect();
    assert_eq!(
        read,
        HANDBOOK_CHAPTERS.iter().map(|page| handbook(page)).collect::<Vec<_>>()
    );
}

#[test]
fn edit_changes_the_given_details_alone_and_delete_removes_the_book() {
    let shelf = Shelf::new();
    let id = shelf.fetch_the_book(&["--title", "The Tally Handbook", "--author", "The Tally Project"]);
    let before = shelf.library().summary(id).unwrap().details;

    shelf
        .rknit(&["edit", &id.to_string(), "--title", "Counting Birds", "--lang", "nl"])
        .unwrap();

    assert_eq!(
        shelf.library().summary(id).unwrap().details,
        Details {
            title: "Counting Birds".to_string(),
            lang_code: "nl".to_string(),
            ..before
        }
    );
    assert!(shelf
        .rknit(&["edit", &id.to_string()])
        .unwrap_err()
        .cause
        .starts_with("Nothing to change"));
    assert_eq!(
        shelf.rknit(&["edit", "99", "--title", "No Book"]).unwrap_err().cause,
        "The library has no document 99"
    );

    assert_eq!(
        shelf.rknit(&["delete", "99"]).unwrap_err().cause,
        "The library has no document 99"
    );
    shelf.rknit(&["delete", &id.to_string()]).unwrap();
    assert_eq!(shelf.rknit(&["list"]).unwrap(), "");
}

#[test]
fn a_strict_fetch_stops_at_the_first_failure_and_stores_nothing() {
    let shelf = Shelf::new();
    let site = OnePageFails::new(HANDBOOK_CHAPTERS[1], ErrorCode::ContentNotFound);
    let pages = [handbook(HANDBOOK_CHAPTERS[0]), handbook(HANDBOOK_CHAPTERS[1])];

    let error = shelf
        .readknit_through(site, &["fetch", &pages[0], &pages[1], "--strict"])
        .unwrap_err();

    assert_eq!(error.cause, format!("{} does not answer", pages[1]));
    assert!(shelf.library().documents().unwrap().is_empty());
}

/// Returns the entries of the .zip file at `path`.
fn zip_entries(path: &str) -> HashSet<String> {
    let archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    archive.file_names().map(String::from).collect()
}
