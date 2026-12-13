//! Integration tests for storing, listing, renaming, deleting, and
//! re-fetching books in a SQLite library using local site fixtures.

#[path = "../../../fixtures/test_sites.rs"]
#[allow(dead_code)]
mod test_sites;

use rknit_core::contract::*;
use rknit_core::ir::*;
use rknit_core::web::sitemap::sitemap_from_html_str;
use rknit_core::web::{UrlDesc, WebSource};
use rknit_core::{FetchInto, Library};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use test_sites::*;

fn details() -> Details {
    Details {
        title: "Saved Pages".to_string(),
        author: "ReadKnit".to_string(),
        publisher: "ReadKnit".to_string(),
        description: "Pages of the test sites".to_string(),
        lang_code: "en".to_string(),
    }
}

fn tutorials_urls() -> Vec<UrlDesc> {
    sitemap_from_html_str(SITEMAP_CONTAINER, TUTORIALS_URL)
}

fn downloader(site: &'static str) -> Arc<DownloaderFromLocalCache> {
    Arc::new(DownloaderFromLocalCache {
        site,
        latency: Duration::ZERO,
    })
}

/// Returns a `WebSource` backed by a local fixture site.
fn web(site: &'static str, urls: Vec<UrlDesc>, follow_internal_links: bool) -> WebSource {
    WebSource {
        follow_internal_links,
        ..WebSource::new(urls, downloader(site))
    }
}

#[test]
fn documents_are_listed_renamed_and_deleted() {
    let root = TempDir::new().unwrap();
    let library_file = root.path().join("books.sqlite");
    let mut library = Library::open(library_file.to_str().unwrap()).unwrap();
    let observer: Arc<dyn ProgressTracker> = Arc::new(SavedPagesAlone);
    let handbook = library
        .fetch(
            &web(HANDBOOK, handbook_urls(), false),
            FetchInto::NewDocument(&details()),
            "null",
            &observer,
        )
        .unwrap();
    let tutorials = library
        .fetch(
            &web(TUTORIALS, tutorials_urls(), false),
            FetchInto::NewDocument(&Details {
                title: "Tutorials".to_string(),
                ..details()
            }),
            "null",
            &observer,
        )
        .unwrap();

    let titles = |library: &Library| -> Vec<String> {
        library
            .documents()
            .unwrap()
            .into_iter()
            .map(|book| book.details.title)
            .collect()
    };
    // Newest first
    assert_eq!(titles(&library), ["Tutorials", "Saved Pages"]);

    library
        .update_details(
            handbook,
            &Details {
                title: "The Tally Handbook".to_string(),
                ..details()
            },
        )
        .unwrap();
    assert_eq!(library.document(handbook).unwrap().details.title, "The Tally Handbook");

    // Deleting a book removes its own sections and images without affecting other books.
    let before = library.document(handbook).unwrap();
    assert!(!before.assets.is_empty());
    library.delete_document(tutorials).unwrap();
    assert_eq!(titles(&library), ["The Tally Handbook"]);
    assert!(library.document(tutorials).is_err());
    assert!(library.outline(tutorials).is_err());
    assert_eq!(library.document(handbook).unwrap(), before);
    assert_eq!(before.sections.len(), HANDBOOK_CHAPTERS.len());

    let connection = rusqlite::Connection::open(&library_file).unwrap();
    let rows = |table: &str| -> i64 {
        connection
            .query_row(
                format!("SELECT COUNT(*) FROM {} WHERE document_id = ?1", table).as_str(),
                [tutorials],
                |row| row.get(0),
            )
            .unwrap()
    };
    assert_eq!((rows("sections"), rows("assets")), (0, 0));
}

#[test]
fn a_document_fetched_again_takes_the_place_of_the_old_one() {
    let root = TempDir::new().unwrap();
    let mut library = Library::open(root.path().join("books.sqlite").to_str().unwrap()).unwrap();
    let observer: Arc<dyn ProgressTracker> = Arc::new(SavedPagesAlone);
    let first_source = r#"{"address":"https://example.com/first"}"#;
    let id = library
        .fetch(
            &web(HANDBOOK, handbook_urls(), false),
            FetchInto::NewDocument(&details()),
            first_source,
            &observer,
        )
        .unwrap();
    assert_eq!(library.documents().unwrap()[0].source, first_source);
    let renamed = Details {
        title: "Renamed by the user".to_string(),
        ..details()
    };
    library.update_details(id, &renamed).unwrap();
    let created_at = library.summary(id).unwrap().created_at;

    // Fetched again, from a source that now lists other pages
    let second_source = r#"{"address":"https://example.com/second"}"#;
    let again = library
        .fetch(
            &web(TUTORIALS, tutorials_urls(), false),
            FetchInto::Replacing(id),
            second_source,
            &observer,
        )
        .unwrap();
    assert_eq!(again, id);

    let books = library.documents().unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(
        (books[0].id, &books[0].details, &books[0].source),
        (id, &renamed, &second_source.to_string())
    );
    assert_eq!(books[0].section_count as usize, tutorials_urls().len());
    assert_eq!(library.summary(id).unwrap().created_at, created_at);
    let stored = library.document(id).unwrap();
    // Only the new pages and their images remain
    let fresh_root = TempDir::new().unwrap();
    let mut fresh = Library::open(fresh_root.path().join("books.sqlite").to_str().unwrap()).unwrap();
    let fresh_id = fresh
        .fetch(
            &web(TUTORIALS, tutorials_urls(), false),
            FetchInto::NewDocument(&details()),
            second_source,
            &observer,
        )
        .unwrap();
    let expected = fresh.document(fresh_id).unwrap();
    assert_eq!(stored.sections, expected.sections);
    assert_eq!(stored.assets, expected.assets);

    assert!(library
        .fetch(
            &web(HANDBOOK, handbook_urls(), false),
            FetchInto::Replacing(id + 1),
            second_source,
            &observer
        )
        .is_err());
    assert_eq!(library.documents().unwrap().len(), 1);
}
