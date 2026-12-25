use super::*;
use std::sync::Mutex;

struct TwoPages;

impl PageLoader for TwoPages {
    fn page_response(&self, url: String) -> Answer<PageResponse> {
        Ok(PageResponse {
            text: self.page(url.clone())?,
            url,
        })
    }

    fn page(&self, url: String) -> Answer<String> {
        let prose = "This sentence is here so the page has enough text to be read as an article. ".repeat(8);
        Ok(match url.as_str() {
            "https://example.com/one" => format!(
                "<html><head><title>One</title></head><body><article><h1>One</h1><p>{}</p><p>See <a href=\"https://example.com/two#part\">the part</a>.</p><p><img src=\"https://example.com/pic.png\" alt=\"A picture\"></p></article></body></html>",
                prose
            ),
            "https://example.com/two" => format!(
                "<html><head><title>Two</title></head><body><article><h1>Two</h1><p>{}</p><h2 id=\"part\">Part</h2><p>{}</p></article></body></html>",
                prose, prose
            ),
            _ => {
                return Err(ReadKnitError::Failed {
                    reason: format!("No page {}", url),
                    code: ErrorCode::ContentNotFound,
                })
            }
        })
    }

    fn file(&self, url: String) -> Answer<Vec<u8>> {
        match url.as_str() {
            "https://example.com/pic.png" => Ok(b"\x89PNG\r\n\x1a\n-not-really-a-picture".to_vec()),
            _ => Err(ReadKnitError::Failed {
                reason: format!("No file {}", url),
                code: ErrorCode::ContentNotFound,
            }),
        }
    }
}

#[derive(Default)]
struct Recorder {
    downloads: Mutex<Vec<String>>,
    failures: Mutex<Vec<String>>,
    told: Mutex<Vec<String>>,
}

impl FetchObserver for Recorder {
    fn did_download(&self, download: Download) {
        self.downloads
            .lock()
            .unwrap()
            .push(format!("{} {}", download.media_type, download.url));
    }

    fn did_fail(&self, download: Download, reason: String) -> bool {
        self.failures
            .lock()
            .unwrap()
            .push(format!("{}: {}", download.url, reason));
        false
    }

    fn will_download_pages(&self, count: u32) {
        self.told.lock().unwrap().push(format!("{} pages", count));
    }

    fn will_download_images(&self, count: u32) {
        self.told.lock().unwrap().push(format!("{} images", count));
    }

    fn is_cancelled(&self) -> bool {
        false
    }
}

fn details(title: &str) -> Details {
    Details {
        title: title.to_string(),
        author: "ReadKnit".to_string(),
        lang_code: "en".to_string(),
        ..Default::default()
    }
}

fn url(url: &str, title: &str) -> UrlDesc {
    UrlDesc {
        url: url.to_string(),
        title: title.to_string(),
        sub_urls: vec![],
    }
}

fn request(urls: Vec<UrlDesc>, replacing: Option<i64>, source: &str) -> FetchRequest {
    FetchRequest {
        urls,
        replacing,
        details: details("Two Pages"),
        source: source.to_string(),
        follow_internal_links: false,
        jobs: 2,
    }
}

#[test]
fn a_document_is_fetched_again_from_where_its_pages_came_from() {
    let folder = tempfile::TempDir::new().unwrap();
    let library = Library::new(folder.path().join("library.sqlite").to_str().unwrap().to_string());
    let loader: Arc<dyn PageLoader> = Arc::new(TwoPages);
    let origin = r#"{"address":"https://example.com/one","excluded":[],"follow_internal_links":false,"links":[{"url":"https://example.com/one"},{"url":"https://example.com/two"}],"toc":"links","toc_label":"Links"}"#;
    let id = library
        .fetch(
            request(vec![url("https://example.com/one", "One")], None, origin),
            Some(loader.clone()),
            Arc::new(Recorder::default()),
        )
        .unwrap();
    assert_eq!(library.documents().unwrap()[0].section_count, 1);

    let recorder = Arc::new(Recorder::default());
    assert_eq!(
        library
            .refetch(id, loader.clone(), Some(loader.clone()), 2, recorder.clone())
            .unwrap(),
        id
    );
    let documents = library.documents().unwrap();
    assert_eq!(
        (documents[0].section_count, documents[0].details.title.as_str()),
        (2, "Two Pages")
    );
    assert_eq!(documents[0].source, origin);
    assert_eq!(*recorder.told.lock().unwrap(), ["2 pages", "1 images"]);

    let unknown = library
        .fetch(
            request(vec![url("https://example.com/two", "Two")], None, "null"),
            Some(loader.clone()),
            Arc::new(Recorder::default()),
        )
        .unwrap();
    let error = library
        .refetch(unknown, loader.clone(), Some(loader), 2, Arc::new(Recorder::default()))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "This document does not say where its pages came from, so it cannot be fetched again"
    );
}

#[test]
fn a_document_is_fetched_listed_exported_and_deleted() {
    let folder = tempfile::TempDir::new().unwrap();
    let library = Library::new(folder.path().join("library.sqlite").to_str().unwrap().to_string());
    let loader: Arc<dyn PageLoader> = Arc::new(TwoPages);
    let recorder = Arc::new(Recorder::default());
    let both = || {
        vec![
            url("https://example.com/one", "One"),
            url("https://example.com/two", "Two"),
        ]
    };

    let id = library
        .fetch(
            request(both(), None, r#"{"address":"https://example.com/one"}"#),
            Some(loader.clone()),
            recorder.clone(),
        )
        .unwrap();
    assert_eq!(*recorder.failures.lock().unwrap(), Vec::<String>::new());
    let mut downloads = recorder.downloads.lock().unwrap().clone();
    downloads.sort();
    assert_eq!(
        downloads,
        [
            "image/png https://example.com/pic.png",
            "text/html https://example.com/one",
            "text/html https://example.com/two"
        ]
    );

    let documents = library.documents().unwrap();
    assert_eq!(documents.len(), 1);
    assert_eq!(
        (
            documents[0].id,
            documents[0].details.title.as_str(),
            documents[0].section_count
        ),
        (id, "Two Pages", 2)
    );
    assert_eq!(documents[0].source, r#"{"address":"https://example.com/one"}"#);
    let outline = library.outline(id).unwrap();
    assert_eq!(outline.sections[1].title, "Two");
    assert_eq!(outline.sections[1].source_url, "https://example.com/two");

    library.update_details(id, details("Renamed")).unwrap();
    let again = library
        .fetch(
            request(
                vec![url("https://example.com/two", "Two")],
                Some(id),
                r#"{"address":"https://example.com/two"}"#,
            ),
            Some(loader.clone()),
            recorder.clone(),
        )
        .unwrap();
    assert_eq!(again, id);
    let documents = library.documents().unwrap();
    assert_eq!(
        (
            documents.len(),
            documents[0].details.title.as_str(),
            documents[0].section_count,
            documents[0].source.as_str()
        ),
        (1, "Renamed", 1, r#"{"address":"https://example.com/two"}"#)
    );

    library
        .fetch(
            request(both(), Some(id), "null"),
            Some(loader.clone()),
            recorder.clone(),
        )
        .unwrap();
    let cover = concat!(env!("READKNIT_FIXTURES"), "/test_book/images/book.png");
    let epub = folder.path().join("book.epub");
    let exported = library
        .export_epub(id, cover.to_string(), String::new(), epub.to_str().unwrap().to_string())
        .unwrap();
    assert!(epub.is_file());
    assert_eq!(exported.paths, [epub.to_str().unwrap()]);
    let markdown = folder.path().join("markdown");
    library
        .export_markdown(id, markdown.to_str().unwrap().to_string())
        .unwrap();
    assert!(std::fs::read_to_string(markdown.join("README.md"))
        .unwrap()
        .starts_with("# Renamed\n"));
    let one = std::fs::read_to_string(markdown.join("01-one.md")).unwrap();
    assert!(one.contains("[the part](02-two.md#part)"), "{}", one);
    assert!(one.contains("![A picture](Images/"), "{}", one);
    let two = std::fs::read_to_string(markdown.join("02-two.md")).unwrap();
    assert!(two.contains("<a id=\"part\"></a>"), "{}", two);

    let preview = folder.path().join("preview");
    let chapters = library
        .lay_out_preview(id, String::new(), preview.to_str().unwrap().to_string())
        .unwrap();
    assert_eq!(chapters.len(), 2);
    assert!(chapters.iter().all(|chapter| preview.join(chapter).is_file()));

    library.delete_document(id).unwrap();
    assert!(library.documents().unwrap().is_empty());
    assert!(library
        .export_markdown(id, markdown.to_str().unwrap().to_string())
        .is_err());
}

#[test]
fn a_failed_page_stops_the_fetch_when_the_observer_says_so() {
    let folder = tempfile::TempDir::new().unwrap();
    let library = Library::new(folder.path().join("library.sqlite").to_str().unwrap().to_string());
    let recorder = Arc::new(Recorder::default());
    let fetched = library.fetch(
        request(vec![url("https://example.com/missing", "Missing")], None, "null"),
        Some(Arc::new(TwoPages)),
        recorder.clone(),
    );
    assert!(
        matches!(
            fetched,
            Err(ReadKnitError::Failed {
                code: ErrorCode::ContentNotFound,
                ..
            })
        ),
        "{:?}",
        fetched
    );
    assert_eq!(recorder.failures.lock().unwrap().len(), 1);
    assert!(library.documents().unwrap().is_empty());
}

#[test]
fn toc_candidates_come_back_as_records() {
    let page = r#"<html><body><nav aria-label="Chapters"><ul>
        <li><a href="one.html">One</a></li><li><a href="two.html">Two</a></li>
        <li><a href="three.html">Three</a></li></ul></nav></body></html>"#;
    let candidates = discover_toc(
        page.to_string(),
        "https://example.com/book/index.html".to_string(),
        false,
        None,
    );
    assert_eq!(candidates[0].source, TocSource::Navigation);
    assert_eq!(candidates[0].label, "Chapters");
    assert_eq!(candidates[0].url_count, 3);
    assert_eq!(candidates[0].urls[1].url, "https://example.com/book/two.html");
    assert_eq!(candidates[0].urls[1].title, "Two");

    let links = links_in_html(
        r#"<ul><li><a href="a.html">A</a></li><li><a href="b.html">B</a></li></ul>"#.to_string(),
        "https://example.com/dir/".to_string(),
    );
    assert_eq!(
        links.iter().map(|link| link.url.as_str()).collect::<Vec<_>>(),
        ["https://example.com/dir/a.html", "https://example.com/dir/b.html"]
    );
}

struct SometimesDown {
    down: std::sync::atomic::AtomicBool,
}

impl PageLoader for SometimesDown {
    fn page_response(&self, url: String) -> Answer<PageResponse> {
        Ok(PageResponse {
            text: self.page(url.clone())?,
            url,
        })
    }

    fn page(&self, url: String) -> Answer<String> {
        if url.ends_with("/two") && self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ReadKnitError::Failed {
                reason: "The request timed out".to_string(),
                code: ErrorCode::Transient,
            });
        }
        TwoPages.page(url)
    }

    fn file(&self, url: String) -> Answer<Vec<u8>> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ReadKnitError::Failed {
                reason: "The request timed out".to_string(),
                code: ErrorCode::Transient,
            });
        }
        TwoPages.file(url)
    }
}

struct GoesOn;

impl FetchObserver for GoesOn {
    fn did_download(&self, _download: Download) {}
    fn did_fail(&self, _download: Download, _reason: String) -> bool {
        true
    }
    fn will_download_pages(&self, _count: u32) {}
    fn will_download_images(&self, _count: u32) {}
    fn is_cancelled(&self) -> bool {
        false
    }
}

#[derive(Default)]
struct CancelsAfterAPage {
    cancelled: std::sync::atomic::AtomicBool,
    downloads: Mutex<Vec<String>>,
}

impl FetchObserver for CancelsAfterAPage {
    fn did_download(&self, download: Download) {
        self.downloads.lock().unwrap().push(download.url);
        self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    fn did_fail(&self, _download: Download, _reason: String) -> bool {
        true
    }
    fn will_download_pages(&self, _count: u32) {}
    fn will_download_images(&self, _count: u32) {}
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[test]
fn a_cancelled_fetch_downloads_no_more_and_stores_nothing() {
    let folder = tempfile::TempDir::new().unwrap();
    let library = Library::new(folder.path().join("library.sqlite").to_str().unwrap().to_string());
    let both = vec![
        url("https://example.com/one", "One"),
        url("https://example.com/two", "Two"),
    ];
    let observer = Arc::new(CancelsAfterAPage::default());
    let mut request = request(both, None, "null");
    request.jobs = 1;
    let error = library
        .fetch(request, Some(Arc::new(TwoPages)), observer.clone())
        .unwrap_err();
    assert_eq!(error.to_string(), "The fetch was cancelled");
    assert_eq!(*observer.downloads.lock().unwrap(), ["https://example.com/one"]);
    assert!(library.documents().unwrap().is_empty());
}

#[test]
fn what_failed_for_a_reason_of_the_moment_is_kept_missing_and_read_again() {
    let folder = tempfile::TempDir::new().unwrap();
    let library = Library::new(folder.path().join("library.sqlite").to_str().unwrap().to_string());
    let site = Arc::new(SometimesDown {
        down: std::sync::atomic::AtomicBool::new(true),
    });
    let both = vec![
        url("https://example.com/one", "One"),
        url("https://example.com/two", "Two"),
    ];
    let id = library
        .fetch(request(both, None, "null"), Some(site.clone()), Arc::new(GoesOn))
        .unwrap();

    let documents = library.documents().unwrap();
    assert_eq!(documents[0].section_count, 2);
    let mut missing: Vec<(String, MissingKind)> = documents[0]
        .missing
        .iter()
        .map(|m| (m.address.clone(), m.kind))
        .collect();
    missing.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        missing,
        [
            ("https://example.com/pic.png".to_string(), MissingKind::Image),
            ("https://example.com/two".to_string(), MissingKind::Page),
        ]
    );
    assert_eq!(documents[0].missing[0].reason, "The request timed out");
    assert_eq!(library.outline(id).unwrap().sections[1].title, "Two");

    assert_eq!(
        library
            .read_missing(id, Some(site.clone()), Arc::new(GoesOn))
            .unwrap()
            .len(),
        2
    );

    site.down.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(library
        .read_missing(id, Some(site.clone()), Arc::new(GoesOn))
        .unwrap()
        .is_empty());
    assert!(library.documents().unwrap()[0].missing.is_empty());
    let markdown = folder.path().join("markdown");
    library
        .export_markdown(id, markdown.to_str().unwrap().to_string())
        .unwrap();
    let one = std::fs::read_to_string(markdown.join("01-one.md")).unwrap();
    assert!(one.contains("![A picture](Images/"), "{}", one);
    let two = std::fs::read_to_string(markdown.join("02-two.md")).unwrap();
    assert!(two.contains("<a id=\"part\"></a>"), "{}", two);
}

#[test]
fn an_http_status_is_classified_for_loaders() {
    assert_eq!(error_code_for_http_status(404), ErrorCode::ContentNotFound);
    assert_eq!(error_code_for_http_status(503), ErrorCode::Transient);
    assert_eq!(error_code_for_http_status(403), ErrorCode::Unspecified);
}

struct WordCounter;

impl TokenCounter for WordCounter {
    fn name(&self) -> String {
        "swift-words".to_string()
    }

    fn count(&self, text: String) -> u32 {
        text.split_whitespace().count() as u32
    }
}

#[test]
fn chunks_export_works_with_presets_runtime_bytes_and_foreign_token_counters() {
    assert!(tokenizer_presets().iter().any(|p| p.id == "cl100k_base"));
    assert!(tokenizer_download_url("voyage-3".to_string())
        .unwrap()
        .contains("voyage-3"));

    let folder = tempfile::TempDir::new().unwrap();
    let library = Library::new(folder.path().join("library.sqlite").to_str().unwrap().to_string());
    let both = vec![
        url("https://example.com/one", "One"),
        url("https://example.com/two", "Two"),
    ];
    let id = library
        .fetch(
            request(both, None, "null"),
            Some(Arc::new(TwoPages)),
            Arc::new(Recorder::default()),
        )
        .unwrap();

    let foreign = RuntimeTokenizer::from_counter(Arc::new(WordCounter));
    let options = ChunkOptions {
        max_tokens: 60,
        overlap_tokens: 8,
        prepend_heading_path: true,
        include_image_alt: true,
    };
    let records = library
        .chunk_document(id, options.clone(), Some(foreign.clone()))
        .unwrap();
    assert!(records.len() >= 2);
    assert!(records
        .iter()
        .all(|c| c.token_count <= 60 && c.tokenizer == "swift-words"));
    assert!(records
        .iter()
        .any(|c| c.text.contains("A picture") && !c.images.is_empty()));

    let chunks_file = folder.path().join("chunks.jsonl");
    let rendered = library
        .export_chunks(id, chunks_file.to_str().unwrap().to_string(), options, Some(foreign))
        .unwrap();
    assert_eq!(rendered.paths, [chunks_file.to_str().unwrap()]);
    assert_eq!(
        std::fs::read_to_string(chunks_file).unwrap().lines().count(),
        records.len()
    );
}

#[test]
fn pkb_cloud_docs_and_grouped_bundle_exports_work_through_ffi() {
    let catalog = export_catalog();
    assert_eq!(catalog.len(), 10);
    assert!(catalog
        .iter()
        .any(|f| f.id == "obsidian" && f.group == ExportGroupId::Pkb));
    assert!(catalog
        .iter()
        .any(|f| f.id == "notion" && f.group == ExportGroupId::CloudDocs));

    let folder = tempfile::TempDir::new().unwrap();
    let library = Library::new(folder.path().join("library.sqlite").to_str().unwrap().to_string());
    let both = vec![
        url("https://example.com/one", "One"),
        url("https://example.com/two", "Two"),
    ];
    let id = library
        .fetch(
            request(both, None, "null"),
            Some(Arc::new(TwoPages)),
            Arc::new(Recorder::default()),
        )
        .unwrap();

    let html_file = folder.path().join("book.html");
    assert_eq!(
        library
            .export_html(id, html_file.to_str().unwrap().to_string())
            .unwrap()
            .paths,
        [html_file.to_str().unwrap()]
    );
    assert!(std::fs::read_to_string(&html_file)
        .unwrap()
        .contains("data:image/png;base64,"));

    let roam_file = folder.path().join("book.roam.json");
    assert_eq!(
        library
            .export_roam(id, roam_file.to_str().unwrap().to_string())
            .unwrap()
            .paths,
        [roam_file.to_str().unwrap()]
    );
    assert!(std::fs::read_to_string(&roam_file)
        .unwrap()
        .contains("[[Two Pages/02 Two]]"));

    let all_zip = folder.path().join("all.zip");
    let result = library
        .export_bundle(
            id,
            all_zip.to_str().unwrap().to_string(),
            BundleExportOptions {
                formats: catalog.iter().map(|f| f.id.clone()).collect(),
                epub_css: String::new(),
                epub_cover_file: None,
                chunk_options: None,
            },
            None,
        )
        .unwrap();
    assert_eq!(result.filename, "Two Pages-all-formats.zip");
    assert_eq!(result.formats.len(), 10);
    let zip = zip::ZipArchive::new(std::fs::File::open(&all_zip).unwrap()).unwrap();
    let names: std::collections::HashSet<String> = zip.file_names().map(String::from).collect();
    assert!(names.contains("reading/Two Pages.epub"));
    assert!(names.contains("reading/markdown/README.md"));
    assert!(names.contains("embedding/Two Pages.jsonl"));
    assert!(names.contains("embedding/Two Pages.chunks.jsonl"));
    assert!(names.contains("pkb/obsidian/_Index.md"));
    assert!(names.contains("pkb/Two Pages.textpack"));
    assert!(names.contains("pkb/logseq/pages/Two Pages.md"));
    assert!(names.contains("pkb/Two Pages.roam.json"));
    assert!(names.contains("cloud-docs/Two Pages.notion.zip"));
    assert!(names.contains("cloud-docs/Two Pages.html"));
}

#[test]
fn redirected_pages_resolve_links_and_images_and_http_failures_keep_retry_delays() {
    struct Redirect;
    impl PageLoader for Redirect {
        fn page(&self, url: String) -> Answer<String> {
            Ok(self.page_response(url)?.text)
        }
        fn page_response(&self, url: String) -> Answer<PageResponse> {
            if url.ends_with("/robots.txt") || url.ends_with("/tdmrep.json") {
                return Ok(PageResponse {
                    text: String::new(),
                    url,
                });
            }
            assert_eq!(url, "https://site.example/old");
            Ok(PageResponse {
                text: include_str!("../../../fixtures/redirected.html").into(),
                url: "https://site.example/guide/index.html".into(),
            })
        }
        fn file(&self, url: String) -> Answer<Vec<u8>> {
            if url == "https://site.example/guide/images/bird.png" {
                return Ok(b"\x89PNG\r\n\x1a\nbird".to_vec());
            }
            Err(ReadKnitError::Http {
                reason: url,
                status: 404,
                retry_after: None,
            })
        }
    }
    let folder = tempfile::tempdir().unwrap();
    let library = Library::new(folder.path().join("saved.sqlite").to_str().unwrap().into());
    let address = "https://site.example/old";
    let id = library
        .fetch(
            request(vec![url(address, "Guide")], None, "null"),
            Some(Arc::new(Redirect)),
            Arc::new(Recorder::default()),
        )
        .unwrap();
    let doc = library.open().unwrap().document(id).unwrap();
    assert_eq!(doc.sections[0].attribution.source, address);
    assert_eq!(doc.assets.len(), 1);
    let mut links = Vec::new();
    contract::visit_inlines(&doc.sections[0].blocks, &mut |inline| {
        if let rknit_api::ir::Inline::Link { href, .. } = inline {
            links.push(href.clone());
        }
    });
    assert!(links.contains(&"https://site.example/guide/notes.html".into()));
    let error = Error::from(ReadKnitError::Http {
        reason: "slow down".into(),
        status: 429,
        retry_after: Some("120".into()),
    });
    assert_eq!(error.retry_after, Some(std::time::Duration::from_secs(120)));
    assert!(error.refused && error.is_transient());
}
