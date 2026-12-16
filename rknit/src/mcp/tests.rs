//! Tests of the tools over the handbook fixture, served from its files
//! instead of the network. Each test uses its own library in a temporary folder.

#[path = "../../../fixtures/test_sites.rs"]
#[allow(dead_code)]
mod test_sites;

use crate::mcp::server::ReadKnit;
use crate::mcp::tools::Report;
use crate::mcp::tools::{self, Export, Fetch, Fetched, Format, GivenDetails, Search, SectionOfBook, UpdateDetails};
use rknit_core::contract::{Error, ErrorCode, Result};
use rknit_core::ir::{Missing, MissingKind};
use rknit_core::web::{Downloader, Origin};
use rmcp::ServiceExt;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use test_sites::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// A library file in a temporary folder that is removed with the test.
struct Shelf(TempDir);

impl Shelf {
    fn new() -> Shelf {
        Shelf(TempDir::new().unwrap())
    }

    fn file(&self, name: &str) -> String {
        self.0.path().join(name).to_str().unwrap().to_string()
    }

    fn library(&self) -> String {
        self.file("library.sqlite")
    }
}

fn saved_handbook() -> DownloaderFromLocalCache {
    DownloaderFromLocalCache {
        site: HANDBOOK,
        latency: Duration::ZERO,
    }
}

fn handbook() -> Arc<dyn Downloader> {
    Arc::new(saved_handbook())
}

fn chapter(index: usize) -> String {
    format!("{}{}", HANDBOOK_URL, HANDBOOK_CHAPTERS[index])
}

fn unreported() -> Report {
    Box::new(|_| {})
}

/// Returns a fetch request for the given pages themselves.
fn of_pages(urls: &[String]) -> Fetch {
    Fetch {
        urls: Some(urls.to_vec()),
        ..Default::default()
    }
}

/// Fetches a book of the first two chapters. The second chapter has images.
fn two_chapters(shelf: &Shelf) -> Fetched {
    tools::fetch(
        &shelf.library(),
        handbook(),
        of_pages(&[chapter(0), chapter(1)]),
        unreported(),
    )
    .unwrap()
}

/// Serves the handbook, except for one page, which fails with a
/// transient error while `down` is set.
struct Flaky {
    saved: DownloaderFromLocalCache,
    page: String,
    down: AtomicBool,
}

impl Downloader for Flaky {
    fn download_url_content_as_string(&self, url: &str) -> Result<String> {
        if url == self.page && self.down.load(Ordering::Relaxed) {
            return Err(Error::with_details(format!("503 from {}", url), ErrorCode::Transient));
        }
        self.saved.download_url_content_as_string(url)
    }

    fn is_html_url(&self, url: &str) -> Result<bool> {
        self.saved.is_html_url(url)
    }

    fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
        self.saved.download_url_content(url)
    }
}

#[test]
fn discover_toc_returns_the_contents_page_table_of_contents_with_its_page_count() {
    let found = tools::discover_toc(handbook().as_ref(), &format!("{}toc.html", HANDBOOK_URL)).unwrap();
    let from_chapter = tools::discover_toc(handbook().as_ref(), &chapter(1)).unwrap();
    assert_eq!(from_chapter[0].urls, found[0].urls);
    let contents = serde_json::to_value(&found[0]).unwrap();
    assert_eq!(contents["source"], "navigation");
    assert_eq!(contents["url_count"], 26);
    let chapters = contents["urls"].as_array().unwrap();
    let tallies = chapters.iter().find(|entry| entry["url"] == chapter(0)).unwrap();
    assert_eq!(tallies["title"], "4. Understanding Tallies");
    assert_eq!(tallies["sub_urls"][0]["url"], chapter(1));
}

#[test]
fn a_fetch_of_pages_takes_from_the_first_page_what_the_details_leave_out() {
    let shelf = Shelf::new();
    let unnamed = tools::fetch(&shelf.library(), handbook(), of_pages(&[chapter(0)]), unreported()).unwrap();
    assert_eq!(
        unnamed.document.details.title,
        "Understanding Tallies - The Tally Handbook"
    );
    assert_eq!(unnamed.document.details.lang_code, "en");
    assert_eq!(unnamed.document.details.publisher, "handbook.example");

    let named = Fetch {
        details: Some(GivenDetails {
            title: Some("Tallies".to_string()),
            lang_code: Some("nl".to_string()),
            ..Default::default()
        }),
        ..of_pages(&[chapter(0)])
    };
    let named = tools::fetch(&shelf.library(), handbook(), named, unreported()).unwrap();
    assert_eq!(named.document.details.title, "Tallies");
    assert_eq!(named.document.details.lang_code, "nl");
    assert_eq!(named.document.details.publisher, "handbook.example");
}

#[test]
fn a_fetch_of_a_table_of_contents_leaves_out_the_excluded_pages_and_keeps_where_it_came_from() {
    let shelf = Shelf::new();
    let contents = format!("{}toc.html", HANDBOOK_URL);
    let request = Fetch {
        url: Some(contents.clone()),
        toc: Some("navigation".to_string()),
        exclude: Some(vec![chapter(3), chapter(5)]),
        ..Default::default()
    };
    let book = tools::fetch(&shelf.library(), handbook(), request, unreported()).unwrap();

    let outline = tools::get_document(&shelf.library(), book.document.id)
        .unwrap()
        .sections;
    let outline = serde_json::to_string(&outline).unwrap();
    // The six remaining chapters that the handbook fixture includes (eight minus
    // the two excluded) were read. The pages it does not include appear as
    // missing sections in their positions.
    let missing_pages = book
        .document
        .missing
        .iter()
        .filter(|item| item.kind == MissingKind::Page)
        .count();
    assert_eq!(book.document.section_count as usize - missing_pages, 6);
    assert_eq!(book.document.section_count, 24);
    assert!(outline.contains(&chapter(2)) && !outline.contains(&chapter(3)) && !outline.contains(&chapter(5)));
    assert_eq!(
        Origin::of(&book.document.source).unwrap(),
        Origin {
            address: contents,
            toc: "navigation".to_string(),
            excluded: vec![chapter(3), chapter(5)],
            ..Default::default()
        }
    );
}

#[test]
fn list_documents_and_get_document_return_the_book_and_its_numbered_outline() {
    let shelf = Shelf::new();
    let id = two_chapters(&shelf).document.id;

    let listed = serde_json::to_value(tools::list_documents(&shelf.library()).unwrap()).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], id);
    assert_eq!(listed[0]["section_count"], 2);
    assert_eq!(listed[0]["missing"], json!([]));

    let book = serde_json::to_value(tools::get_document(&shelf.library(), id).unwrap()).unwrap();
    assert_eq!(book["title"], listed[0]["title"]);
    assert_eq!(
        book["sections"],
        json!([
            {
                "title": "Understanding Tallies - The Tally Handbook",
                "source_url": chapter(0),
                "display_order": 1,
                "sections": [],
            },
            {
                "title": "What Is a Tally? - The Tally Handbook",
                "source_url": chapter(1),
                "display_order": 2,
                "sections": [],
            },
        ])
    );
}

#[test]
fn read_section_returns_one_section_as_markdown_and_fails_for_one_that_is_not_there() {
    let shelf = Shelf::new();
    let id = two_chapters(&shelf).document.id;

    let section = tools::read_section(&shelf.library(), SectionOfBook { id, section: 2 }).unwrap();
    assert!(
        section.starts_with("# What Is a Tally? - The Tally Handbook\n\n"),
        "{}",
        &section[..80]
    );
    assert!(section.contains("A *tally* is a list of labels, each with the number of times it was seen."));
    assert!(
        !section.contains("A tally is the one thing this library is about"),
        "the first section came along"
    );

    let no_section = tools::read_section(&shelf.library(), SectionOfBook { id, section: 3 }).unwrap_err();
    assert_eq!(no_section.cause, format!("Document {} has no section 3", id));
    let no_book = tools::read_section(&shelf.library(), SectionOfBook { id: id + 1, section: 1 }).unwrap_err();
    assert_eq!(no_book.cause, format!("The library has no document {}", id + 1));
}

#[test]
fn search_returns_the_sections_that_say_every_word_with_their_book_and_where_they_say_them() {
    let shelf = Shelf::new();
    let id = two_chapters(&shelf).document.id;
    let search = |query: &str, limit: Option<u32>| {
        let request = Search {
            query: query.to_string(),
            limit,
        };
        serde_json::to_value(tools::search(&shelf.library(), request).unwrap()).unwrap()
    };

    // The first chapter does not contain it. The second does, as part of a word.
    let found = search("BORROW", None);
    assert_eq!(found.as_array().unwrap().len(), 1, "{:#}", found);
    assert_eq!(found[0]["document_id"], id);
    assert_eq!(found[0]["document_title"], "Understanding Tallies - The Tally Handbook");
    assert_eq!(found[0]["display_order"], 2);
    assert_eq!(found[0]["title"], "What Is a Tally? - The Tally Handbook");
    let marked: Vec<&str> = found[0]["excerpt"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|part| part["matched"] == true)
        .map(|part| part["text"].as_str().unwrap())
        .collect();
    assert!(
        !marked.is_empty() && marked.iter().all(|text| text.eq_ignore_ascii_case("borrow")),
        "{:#}",
        found
    );

    // Both chapters contain "tally", but not together with "borrow". At most `limit` are returned.
    assert_eq!(search("tally", None).as_array().unwrap().len(), 2);
    assert_eq!(search("tally", Some(1)).as_array().unwrap().len(), 1);
    assert_eq!(search("tally borrow", None)[0]["display_order"], 2);
    assert_eq!(search("tally borrow", None).as_array().unwrap().len(), 1);
    assert_eq!(search("no such wordsanywhere", None), json!([]));
}

#[test]
fn export_writes_a_valid_epub_a_markdown_folder_and_a_jsonl_file() {
    let shelf = Shelf::new();
    let id = two_chapters(&shelf).document.id;
    let to = |format: Format, name: &str, cover_image: Option<&str>| {
        let request = Export {
            id,
            format,
            path: shelf.file(name),
            cover_image: cover_image.map(str::to_string),
            css: None,
            tokenizer: None,
            max_tokens: None,
            overlap_tokens: None,
            prepend_heading_path: None,
            include_image_alt: None,
        };
        tools::export(&shelf.library(), handbook().as_ref(), request).unwrap()
    };

    let cover = concat!(env!("READKNIT_FIXTURES"), "/test_book/images/book.png");
    let epub = to(Format::Epub, "book.epub", Some(cover));
    assert_eq!(epub.paths, [shelf.file("book.epub")]);
    assert_valid_epub(shelf.file("book.epub").as_ref());

    // A multi-file format is one .zip of a folder named after the book.
    let markdown = to(Format::Markdown, "book.zip", None);
    assert_eq!(markdown.paths, [shelf.file("book.zip")]);
    let entries = zip_entries(&shelf.file("book.zip"));
    let folder = entries
        .iter()
        .find_map(|entry| entry.strip_suffix("/README.md"))
        .unwrap()
        .to_string();
    assert!(entries.iter().all(|entry| entry.starts_with(&format!("{}/", folder))));

    to(Format::Jsonl, "book.jsonl", None);
    assert_eq!(
        std::fs::read_to_string(shelf.file("book.jsonl"))
            .unwrap()
            .lines()
            .count(),
        2
    );

    let chunks_rendering = tools::export(
        &shelf.library(),
        handbook().as_ref(),
        Export {
            id,
            format: Format::Chunks,
            path: shelf.file("chunks.jsonl"),
            cover_image: None,
            css: None,
            tokenizer: Some("heuristic".to_string()),
            max_tokens: Some(120),
            overlap_tokens: Some(16),
            prepend_heading_path: Some(true),
            include_image_alt: Some(true),
        },
    )
    .unwrap();
    assert_eq!(chunks_rendering.paths, [shelf.file("chunks.jsonl")]);
    let chunk_lines: Vec<serde_json::Value> = std::fs::read_to_string(shelf.file("chunks.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(chunk_lines.len() >= 2);
    assert!(chunk_lines.iter().all(|c| c["token_count"].as_u64().unwrap() <= 120));
    assert!(tools::list_tokenizers(&shelf.library())
        .iter()
        .any(|t| t.preset.id == "cl100k_base"));

    // PKB and Cloud Doc exports
    assert_eq!(
        to(Format::Obsidian, "obsidian.zip", None).paths,
        [shelf.file("obsidian.zip")]
    );
    assert!(zip_entries(&shelf.file("obsidian.zip")).contains(&format!("{}/_Index.md", folder)));
    assert_eq!(
        to(Format::Textpack, "book.textpack", None).paths,
        [shelf.file("book.textpack")]
    );
    assert_eq!(to(Format::Logseq, "logseq.zip", None).paths, [shelf.file("logseq.zip")]);
    assert!(zip_entries(&shelf.file("logseq.zip"))
        .iter()
        .any(|e| e.starts_with(&format!("{}/pages/", folder))));
    assert_eq!(
        to(Format::Roam, "book.roam.json", None).paths,
        [shelf.file("book.roam.json")]
    );
    assert_eq!(
        to(Format::Notion, "book.notion.zip", None).paths,
        [shelf.file("book.notion.zip")]
    );
    assert_eq!(to(Format::Html, "book.html", None).paths, [shelf.file("book.html")]);
}

#[test]
fn a_page_that_fails_for_the_moment_is_missing_until_retry_missing_fills_it() {
    let shelf = Shelf::new();
    let flaky = Arc::new(Flaky {
        saved: saved_handbook(),
        page: chapter(1),
        down: AtomicBool::new(true),
    });

    let book = tools::fetch(
        &shelf.library(),
        flaky.clone(),
        of_pages(&[chapter(0), chapter(1)]),
        unreported(),
    )
    .unwrap();
    let id = book.document.id;
    let missing = Missing {
        address: chapter(1),
        kind: MissingKind::Page,
        reason: format!("503 from {}", chapter(1)),
    };
    assert_eq!(book.document.missing, [missing]);
    assert_eq!(
        serde_json::to_value(&book.failed).unwrap(),
        json!([{ "url": chapter(1), "media_type": "text/html", "cause": format!("503 from {}", chapter(1)), "code": "transient" }])
    );

    flaky.down.store(false, Ordering::Relaxed);
    assert!(tools::retry_missing(&shelf.library(), flaky, id, unreported())
        .unwrap()
        .is_empty());
    assert!(tools::get_document(&shelf.library(), id)
        .unwrap()
        .document
        .missing
        .is_empty());
    assert!(tools::read_section(&shelf.library(), SectionOfBook { id, section: 2 })
        .unwrap()
        .contains("A *tally* is a list of labels"));
}

#[test]
fn refetch_fetches_the_same_pages_again_in_the_books_place() {
    let shelf = Shelf::new();
    let named = Fetch {
        details: Some(GivenDetails {
            title: Some("Tallies".to_string()),
            ..Default::default()
        }),
        ..of_pages(&[chapter(0), chapter(1)])
    };
    let first = tools::fetch(&shelf.library(), handbook(), named, unreported())
        .unwrap()
        .document;

    // The last progress the read reports: every announced download is done.
    let progress = Arc::new(Mutex::new((0, 0)));
    let reported = progress.clone();
    let report: Report = Box::new(move |now| *reported.lock().unwrap() = (now.done(), now.coming()));
    let again = tools::refetch(&shelf.library(), handbook(), first.id, report)
        .unwrap()
        .document;

    assert_eq!(*progress.lock().unwrap(), (3, 3));
    assert_eq!(again, first);
    assert_eq!(tools::list_documents(&shelf.library()).unwrap().len(), 1);
}

#[test]
fn update_details_changes_the_given_details_alone_and_delete_document_removes_the_book() {
    let shelf = Shelf::new();
    let book = tools::fetch(&shelf.library(), handbook(), of_pages(&[chapter(0)]), unreported())
        .unwrap()
        .document;
    let renamed = |id: i64| UpdateDetails {
        id,
        details: GivenDetails {
            title: Some("Tallies".to_string()),
            author: Some(String::new()),
            ..Default::default()
        },
    };

    let updated = tools::update_details(&shelf.library(), renamed(book.id)).unwrap();
    assert_eq!(
        (updated.details.title.as_str(), updated.details.author.as_str()),
        ("Tallies", "")
    );
    assert_eq!(updated.details.publisher, book.details.publisher);
    assert_eq!(updated.details.lang_code, book.details.lang_code);
    let unknown = format!("The library has no document {}", book.id + 1);
    assert_eq!(
        tools::update_details(&shelf.library(), renamed(book.id + 1))
            .unwrap_err()
            .cause,
        unknown
    );

    assert_eq!(
        tools::delete_document(&shelf.library(), book.id + 1).unwrap_err().cause,
        unknown
    );
    assert_eq!(tools::delete_document(&shelf.library(), book.id).unwrap(), updated);
    assert!(tools::list_documents(&shelf.library()).unwrap().is_empty());
}

#[tokio::test]
async fn a_fetch_tells_the_client_that_asks_how_many_downloads_are_done_of_those_coming() {
    let shelf = Shelf::new();
    let (client, server) = tokio::io::duplex(1 << 16);
    let server = ReadKnit::new(shelf.library(), handbook()).serve(tokio::io::split(server));
    tokio::spawn(async move { server.await.unwrap().waiting().await });
    let (from_server, mut to_server) = tokio::io::split(client);
    let mut from_server = BufReader::new(from_server).lines();

    let messages = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" },
        }}),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "fetch",
            "arguments": { "urls": [chapter(0), chapter(1)] },
            "_meta": { "progressToken": "the fetch" },
        }}),
    ];
    for message in messages {
        to_server.write_all(format!("{}\n", message).as_bytes()).await.unwrap();
    }

    let mut told = vec![];
    let answer = loop {
        let message: serde_json::Value =
            serde_json::from_str(&from_server.next_line().await.unwrap().unwrap()).unwrap();
        if message["method"] == "notifications/progress" {
            assert_eq!(message["params"]["progressToken"], "the fetch");
            told.push((
                message["params"]["progress"].as_f64().unwrap(),
                message["params"]["total"].as_f64().unwrap(),
            ));
        } else if message["id"] == 2 {
            break message;
        }
    };
    // The two pages, then the figure of the second page.
    assert_eq!(told, [(1.0, 2.0), (2.0, 2.0), (3.0, 3.0)]);
    assert_eq!(answer["result"]["structuredContent"]["section_count"], 2);
    assert_eq!(answer["result"]["structuredContent"]["failed"], json!([]));
}

/// Returns the entries of the .zip file at `path`.
fn zip_entries(path: &str) -> std::collections::HashSet<String> {
    let archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    archive.file_names().map(String::from).collect()
}

#[test]
fn mcp_scope_restricts_search_and_direct_reads_without_hiding_browser_books() {
    let shelf = Shelf::new();
    let path = shelf.library();
    let hidden = two_chapters(&shelf).document.id;
    let allowed = two_chapters(&shelf).document.id;
    let mut host = rknit_core::Library::open(&path).unwrap();
    host.set_mcp_scope(Some(("topic: notes", &[allowed]))).unwrap();
    assert_eq!(tools::list_documents(&path).unwrap().len(), 1);
    assert_eq!(host.documents().unwrap().len(), 2);
    let hits = tools::search(
        &path,
        Search {
            query: "borrow".into(),
            limit: Some(1),
        },
    )
    .unwrap();
    assert_eq!(hits[0].document_id, allowed);
    assert!(tools::get_document(&path, hidden).is_err());
    assert!(tools::read_section(&path, SectionOfBook { id: hidden, section: 1 }).is_err());
    assert!(tools::read_section(
        &path,
        SectionOfBook {
            id: allowed,
            section: 1
        }
    )
    .is_ok());
    assert!(tools::delete_document(&path, allowed).is_err());
    assert!(host.set_mcp_scope(Some(("invalid", &[9999]))).is_err());
    assert_eq!(tools::list_documents(&path).unwrap()[0].id, allowed);
    host.set_mcp_scope(Some(("", &[]))).unwrap();
    assert!(tools::list_documents(&path).unwrap().is_empty());
    host.set_mcp_scope(None).unwrap();
    assert_eq!(tools::list_documents(&path).unwrap().len(), 2);
}
