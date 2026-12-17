#[path = "../../fixtures/test_book.rs"]
mod test_book;

use rknit_api::contract::{safe_export_stem, Disk, Memory};
use rknit_api::plugin::RendererPlugin;
use rknit_plugins::epub::{Epub, EpubPackage};
use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::Path;
use test_book::*;
use zip::{CompressionMethod, ZipArchive};

const TEST_BOOK_DIR: &str = concat!(env!("READKNIT_FIXTURES"), "/test_book");

fn test_epub() -> Epub {
    Epub {
        package: EpubPackage {
            css: "p { color: black; }".to_string(),
            cover: Some(test_cover()),
        },
    }
}

fn laid_out_package() -> BTreeMap<String, Vec<u8>> {
    let mut memory = Memory::default();
    test_epub()
        .package
        .lay_out(&test_document(), &mut memory)
        .expect("Failed to lay out the package");
    memory.files
}

fn epub_name() -> String {
    format!("{}.epub", safe_export_stem(&test_document().details.title))
}

fn epub_file() -> ZipArchive<Cursor<Vec<u8>>> {
    let mut memory = Memory::default();
    test_epub()
        .render(&test_document(), &(), &mut memory)
        .expect("Failed to create output epub");
    ZipArchive::new(Cursor::new(memory.files.remove(&epub_name()).unwrap())).unwrap()
}

fn assert_file_content(file_name: &str) {
    let test_content = std::fs::read_to_string(format!("{}/{}", TEST_BOOK_DIR, file_name)).unwrap();
    let output_content = String::from_utf8(laid_out_package().remove(file_name).unwrap()).unwrap();
    assert_eq!(test_content, output_content);
}

#[test]
fn broken_anchors_in_epub_keep_the_label_and_only_link_to_other_chapters() {
    let mut document = test_document();
    let first = &mut document.sections[0];
    first.sections.clear();
    first.blocks = rknit_sources::web::html::read_html(
        r##"<p><a href="#missing">Local</a> <a href="#here">Here</a> <a href="chapter-2#missing">Next</a></p>
            <h2 id="here">Here</h2>"##,
        &first.attribution.source,
        &Default::default(),
    );

    let mut memory = Memory::default();
    test_epub().package.lay_out(&document, &mut memory).unwrap();
    let chapter = std::str::from_utf8(&memory.files["Texts/file-1.html"]).unwrap();
    assert!(
        chapter.contains(r##"<p>Local <a href="#here">Here</a> <a href="file-2.html">Next</a></p>"##),
        "{chapter}"
    );
}

#[test]
fn a_webp_picture_is_redrawn_as_a_jpeg_or_with_transparency_as_a_png_and_shown_there() {
    let pie = include_bytes!(concat!(
        env!("READKNIT_FIXTURES"),
        "/tutorials/https_media_tutorials_example_uploads_2024_03_pie_chart_webp"
    ));
    let see_through = image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 0]));
    let mut clear = Cursor::new(Vec::new());
    see_through.write_to(&mut clear, image::ImageFormat::WebP).unwrap();
    let webp = |path: &str, data: Vec<u8>| rknit_api::ir::Asset {
        path: path.to_string(),
        mime_type: rknit_api::ir::MimeType::WEBP,
        data,
    };
    let mut document = test_document();
    document.assets = vec![
        webp("Images/pie.webp", pie.to_vec()),
        webp("Images/clear.webp", clear.into_inner()),
    ];
    let html = r#"<p><img src="Images/pie.webp" alt="pie"> <img src="Images/clear.webp" alt="clear"></p>"#;
    let assets = ["Images/pie.webp", "Images/clear.webp"]
        .map(String::from)
        .into_iter()
        .collect();
    document.sections[0].blocks = rknit_sources::web::html::read_html(html, "https://example.com/book/", &assets);

    let mut memory = Memory::default();
    test_epub().package.lay_out(&document, &mut memory).unwrap();
    let files = memory.files;
    assert!(!files.keys().any(|path| path.ends_with(".webp")));
    let pie_drawn = image::load_from_memory_with_format(&files["Images/pie.jpg"], image::ImageFormat::Jpeg).unwrap();
    let original = image::load_from_memory(pie).unwrap();
    assert_eq!(
        (pie_drawn.width(), pie_drawn.height()),
        (original.width(), original.height())
    );
    let clear_drawn = image::load_from_memory_with_format(&files["Images/clear.png"], image::ImageFormat::Png).unwrap();
    assert_eq!(clear_drawn.to_rgba8(), see_through);

    let opf = String::from_utf8(files["content.opf"].clone()).unwrap();
    assert!(
        opf.contains(r#"href="Images/pie.jpg" media-type="image/jpeg""#),
        "{}",
        opf
    );
    assert!(
        opf.contains(r#"href="Images/clear.png" media-type="image/png""#),
        "{}",
        opf
    );
    let chapter = String::from_utf8(files["Texts/file-1.html"].clone()).unwrap();
    assert!(
        chapter.contains(r#"src="../Images/pie.jpg""#) && chapter.contains(r#"src="../Images/clear.png""#),
        "{}",
        chapter
    );
}

#[test]
fn exported_opf() {
    assert_file_content("content.opf");
}

#[test]
fn exported_container_xml() {
    assert_file_content("META-INF/container.xml");
}

#[test]
fn exported_toc() {
    assert_file_content("toc.ncx");
}

#[test]
fn exported_navigation_document() {
    assert_file_content("nav.xhtml");
}

#[test]
fn exported_chapter() {
    assert_file_content("Texts/file-1.html");
    assert_eq!(laid_out_package()["Styles/book_stylesheet.css"], b"p { color: black; }");
}

#[test]
fn exported_mimetype() {
    assert_file_content("mimetype");
}

#[test]
fn exported_epub_file() {
    let mut epub = epub_file();
    let mut zipped = BTreeMap::new();
    for i in 0..epub.len() {
        let mut entry = epub.by_index(i).unwrap();
        if entry.is_file() {
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            zipped.insert(entry.name().to_string(), content);
        }
    }

    let laid_out = laid_out_package();
    assert_eq!(laid_out.keys().collect::<Vec<_>>(), zipped.keys().collect::<Vec<_>>());
    for (path, expected) in &laid_out {
        assert_eq!(expected, &zipped[path], "content of {}", path);
    }
}

#[test]
fn an_epub_in_memory_is_the_epub_file() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("test_book");
    let written = test_epub()
        .render(&test_document(), &(), &mut Disk::at(&folder))
        .expect("Failed to create output epub");
    assert_eq!(written.paths, [folder.to_str().unwrap()]);
    let mut memory = Memory::default();
    let rendering = test_epub().render(&test_document(), &(), &mut memory).unwrap();
    assert!(rendering.paths.is_empty(), "files in memory are stored at no path");
    let on_disk = std::fs::read(folder.join(epub_name())).unwrap();
    assert_eq!(memory.files.keys().collect::<Vec<_>>(), [&epub_name()]);
    assert!(
        memory.files[&epub_name()] == on_disk,
        "the epub in memory differs from the file"
    );
    assert_eq!(test_epub().metadata().check().map_err(|error| error.cause), Ok(()));
    assert_eq!(test_epub().metadata().id, "epub");

    std::fs::remove_dir_all(&folder).expect("Failed to delete test data");
}

#[test]
fn exported_epub_compression() {
    let mut epub = epub_file();
    for i in 0..epub.len() {
        let entry = epub.by_index(i).unwrap();
        if entry.is_file() {
            let stored = entry.name() == "mimetype" || entry.name().ends_with(".png");
            let method = if stored {
                CompressionMethod::Stored
            } else {
                CompressionMethod::Deflated
            };
            assert_eq!(entry.compression(), method, "compression of {}", entry.name());
        }
    }
}
