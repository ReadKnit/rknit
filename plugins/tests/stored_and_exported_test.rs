//! Stores books fetched from the test sites in a library and exports them from it. A stored
//! document must render the same as the document that was read.

mod common;
#[path = "../../fixtures/test_sites.rs"]
#[allow(dead_code)]
mod test_sites;

use common::save;
use rknit_api::plugin::RendererPlugin;
use rknit_core::contract::*;
use rknit_core::ir::*;
use rknit_core::web::sitemap::sitemap_from_html_str;
use rknit_core::web::{UrlDesc, WebSource};
use rknit_core::{FetchInto, Library};
use rknit_plugins::epub::{chapter_paths, cover_from_file, Epub, EpubPackage};
use rknit_plugins::markdown::MarkdownFolder;
use std::collections::BTreeMap;
use std::path::Path;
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

/// Returns a web source for the pages of a test site.
fn web(site: &'static str, urls: Vec<UrlDesc>, follow_internal_links: bool) -> WebSource {
    WebSource {
        follow_internal_links,
        ..WebSource::new(urls, downloader(site))
    }
}

fn epub(css: &str) -> Epub {
    let cover = concat!(env!("READKNIT_FIXTURES"), "/test_book/images/book.png");
    Epub {
        package: EpubPackage {
            css: css.to_string(),
            cover: Some(cover_from_file(cover).unwrap()),
        },
    }
}

/// Returns every file under `folder` with its bytes, keyed by its path relative to the folder.
fn files_of(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    walkdir::WalkDir::new(folder)
        .into_iter()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| {
            (
                entry.path().strip_prefix(folder).unwrap().to_str().unwrap().to_string(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_stored_document_is_the_read_document_and_renders_the_same() {
    for (site, urls) in [(TUTORIALS, tutorials_urls()), (HANDBOOK, handbook_urls())] {
        // The document as the source reads it
        let root = TempDir::new().unwrap();
        let observer: Arc<dyn ProgressTracker> = Arc::new(SavedPagesAlone);
        let mut fetched = web(site, urls.clone(), true).read(&observer).unwrap();
        fetched.details = details();

        // The same pages read directly into a library, then read back through a second connection
        // to the file
        let library_file = root.path().join("library/books.sqlite");
        let library_path = library_file.to_str().unwrap();
        let id = Library::open(library_path)
            .unwrap()
            .fetch(
                &web(site, urls, true),
                FetchInto::NewDocument(&details()),
                "null",
                &observer,
            )
            .unwrap();
        let library = Library::open(library_path).unwrap();
        let stored = library.document(id).unwrap();

        assert_eq!(stored.details, details());
        assert_eq!(stored.sections, fetched.sections);
        assert_eq!(stored.assets, fetched.assets);
        let summaries = library.documents().unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].id, id);
        assert_eq!(summaries[0].section_count as usize, sections_in_order(&fetched).len());

        // Markdown exported from the library is identical, file for file, to the Markdown of the
        // read document
        let out = TempDir::new().unwrap();
        let from_fetch = out.path().join("from-fetch");
        let from_library = out.path().join("from-library");
        let stored = library.document(id).unwrap();
        MarkdownFolder
            .render(&fetched, &(), &mut Disk::at(&from_fetch))
            .unwrap();
        let exported = MarkdownFolder
            .render(&stored, &(), &mut Disk::at(&from_library))
            .unwrap();
        assert_eq!(files_of(&from_library), files_of(&from_fetch));
        assert_eq!(exported.paths, [from_library.to_str().unwrap()]);

        // Exported twice, the EPUB is valid both times and contains the same files
        let mut packages = vec![];
        for name in ["first.epub", "second.epub"] {
            let epub_file = out.path().join(name);
            let exported = save(&epub("p { margin: 0; }"), &stored, &epub_file);
            assert_eq!(exported.paths, [epub_file.to_str().unwrap()]);
            assert_valid_epub(&epub_file);
            let epub = epub_file;
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&epub).unwrap()).unwrap();
            let mut package = BTreeMap::new();
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i).unwrap();
                if entry.is_file() {
                    let mut data = vec![];
                    std::io::Read::read_to_end(&mut entry, &mut data).unwrap();
                    package.insert(entry.name().to_string(), data);
                }
            }
            for chapter in chapter_paths(&fetched) {
                assert!(package.contains_key(chapter.as_str()));
            }
            for asset in &fetched.assets {
                assert_eq!(package[asset.path.as_str()], asset.data);
            }
            packages.push(package);
        }
        assert_eq!(packages[0], packages[1]);

        // Laid out for preview, every chapter is a file that links the stylesheets and the images
        // it shows, and all of them are in the folder
        let preview = out.path().join("preview");
        let package = EpubPackage {
            css: "p { margin: 0; }".to_string(),
            cover: None,
        };
        package.lay_out(&stored, &mut Disk::at(&preview)).unwrap();
        for chapter in chapter_paths(&fetched) {
            let file = preview.join(&chapter);
            let xhtml = std::fs::read_to_string(&file).unwrap();
            let doc = kuchikikiki::traits::TendrilSink::one(kuchikikiki::parse_html(), xhtml.as_str());
            let mut references = vec![];
            for link in doc.select("link[rel=stylesheet]").unwrap() {
                references.push(link.attributes.borrow().get("href").unwrap().to_string());
            }
            for img in doc.select("img").unwrap() {
                references.push(img.attributes.borrow().get("src").unwrap().to_string());
            }
            assert!(references.len() >= 2);
            for reference in references {
                assert!(
                    file.parent().unwrap().join(&reference).is_file(),
                    "{} shows {}, which is not in the preview",
                    chapter,
                    reference
                );
            }
        }
        assert_eq!(
            std::fs::read_to_string(preview.join("Styles/book_stylesheet.css")).unwrap(),
            "p { margin: 0; }"
        );
    }
}

#[test]
fn a_page_whose_images_are_webp_keeps_them_and_its_epub_holds_them_redrawn() {
    let root = TempDir::new().unwrap();
    let mut library = Library::open(root.path().join("books.sqlite").to_str().unwrap()).unwrap();
    let observer: Arc<dyn ProgressTracker> = Arc::new(SavedPagesAlone);
    let urls = vec![UrlDesc {
        url: WEBP_TUTORIAL.to_string(),
        ..Default::default()
    }];
    let id = library
        .fetch(
            &web(TUTORIALS, urls, false),
            FetchInto::NewDocument(&details()),
            "null",
            &observer,
        )
        .unwrap();

    // The image is stored in the library as the site served it, as WebP, and the chapter refers to
    // it there
    let stored = library.document(id).unwrap();
    assert_eq!(stored.assets.len(), 1);
    let diagram = &stored.assets[0];
    assert_eq!(diagram.mime_type, MimeType::WEBP);
    assert!(diagram.path.ends_with(".webp"));
    let mut sources = vec![];
    visit_inlines(&stored.sections[0].blocks, &mut |inline| {
        if let Inline::Image { source, .. } = inline {
            sources.push(source.clone());
        }
    });
    assert!(sources.contains(&ImageSource::Asset {
        path: diagram.path.clone()
    }));
    assert!(!sources
        .iter()
        .any(|source| matches!(source, ImageSource::Remote { url, .. } if url == WEBP_PICTURE)));

    // The EPUB contains the image, at the size the site drew it
    let epub_path = root.path().join("book.epub");
    save(&epub(""), &library.document(id).unwrap(), &epub_path);
    assert_valid_epub(&epub_path);
    let mut epub = zip::ZipArchive::new(std::fs::File::open(&epub_path).unwrap()).unwrap();
    // as a JPEG, which older readers display
    let mut jpeg = vec![];
    let redrawn = diagram.path.replace(".webp", ".jpg");
    std::io::Read::read_to_end(&mut epub.by_name(redrawn.as_str()).unwrap(), &mut jpeg).unwrap();
    let in_the_book = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap();
    assert_eq!((in_the_book.width(), in_the_book.height()), (640, 400));
}
