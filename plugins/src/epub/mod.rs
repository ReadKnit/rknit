//! Writes a document as an EPUB. `EpubPackage` lays it out as an EPUB package, which is also what a
//! preview displays, and `Epub` zips the package into an EPUB file.

mod chapter;
mod content_opf;
mod nav;
mod toc_ncx;

#[cfg(test)]
#[path = "../../../fixtures/test_book.rs"]
mod test_fixtures;

use crate::html::Html;
use chapter::chapter_xhtml;
use content_opf::content_opf;
use nav::nav_xhtml;
use rknit_api::contract::{
    missing_page, safe_export_stem, sections_in_order, visit_inlines_mut, Error, Links, Output, Rendering, Result,
    ZipArchive,
};
use rknit_api::ir::{Asset, Document, ImageSource, Inline, MimeType, Section};
use rknit_api::plugin::{CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use toc_ncx::toc_ncx;

const MIME_TYPE_CONTENT: &str = "application/epub+zip";

const CONTAINER_XML_TEMPLATE: &str = r###"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"###;

/// Folder of the chapter files inside the EPUB.
const TEXTS_FOLDER: &str = "Texts";

/// The stylesheet applied to every book.
const READER_CSS: &str = include_str!("reader.css");

/// Path of the reader stylesheet inside the EPUB.
const READER_CSS_PATH: &str = "Styles/reader.css";

/// Path of the book's custom CSS inside the EPUB. It is linked after the reader stylesheet, so its
/// rules take precedence.
const BOOK_CSS_PATH: &str = "Styles/book_stylesheet.css";

/// Path of the navigation document inside the EPUB.
const NAV_PATH: &str = "nav.xhtml";

/// Path of the table of contents for reading systems older than EPUB 3 inside the EPUB.
const NCX_PATH: &str = "toc.ncx";

fn chapter_file_name(display_order: u16) -> String {
    format!("file-{}.html", display_order)
}

/// Path of a chapter's file inside the EPUB.
fn chapter_rel_path(display_order: u16) -> String {
    format!("{}/{}", TEXTS_FOLDER, chapter_file_name(display_order))
}

/// Returns the title used to head and list a section's chapter: its own title, or its position in
/// the book when it has none, because a contents entry without text cannot be selected.
fn section_label(section: &Section, order: u16) -> String {
    if section.title.trim().is_empty() {
        format!("Section {}", order)
    } else {
        section.title.clone()
    }
}

/// Returns the paths of `document`'s chapter files in its package, in reading order. A preview of
/// the package displays each section from its file.
pub fn chapter_paths(document: &Document) -> Vec<String> {
    (1..=sections_in_order(document).len() as u16)
        .map(chapter_rel_path)
        .collect()
}

/// Lays a document out as an EPUB package in a folder: the chapter files, the images, the
/// stylesheets, `content.opf`, `nav.xhtml`, `toc.ncx` and the container files. This is the unzipped
/// content of an EPUB file, and what a preview displays.
pub struct EpubPackage {
    /// The book's custom CSS, applied on top of the reader stylesheet
    pub css: String,
    /// The cover image. A package for a preview does not need one.
    pub cover: Option<Asset>,
}

impl EpubPackage {
    /// Lays the package out in the folder `output`. `mimetype` is written first, as an EPUB file
    /// requires.
    pub fn lay_out(&self, document: &Document, output: &mut dyn Output) -> Result<()> {
        let document = &*with_readable_images(document);
        output.write("mimetype", MIME_TYPE_CONTENT.as_bytes())?;
        output.write(READER_CSS_PATH, READER_CSS.as_bytes())?;
        output.write(BOOK_CSS_PATH, self.css.as_bytes())?;
        output.write("META-INF/container.xml", CONTAINER_XML_TEMPLATE.as_bytes())?;
        for asset in document.assets.iter().chain(self.cover.as_ref()) {
            output.write(&asset.path, &asset.data)?;
        }

        let links = Links::new(document, |order, _| chapter_file_name(order));
        let stylesheets = [format!("../{}", READER_CSS_PATH), format!("../{}", BOOK_CSS_PATH)];
        for (section, order) in sections_in_order(document).into_iter().zip(1..) {
            let file = chapter_file_name(order);
            let content = Html {
                href: &|href| links.localize(href, &file),
                // An EPUB may only display the images it contains, so any other image becomes a
                // link to it
                image_src: &|source| match source {
                    ImageSource::Asset { path } => Some(format!("../{}", path)),
                    ImageSource::Remote { url, .. } if url.contains("://") => None,
                    ImageSource::Remote { url, .. } => Some(url.clone()),
                },
            };
            output.write(
                &chapter_rel_path(order),
                chapter_xhtml(
                    section,
                    &section_label(section, order),
                    missing_page(document, section),
                    &content,
                    &stylesheets,
                )
                .as_bytes(),
            )?;
        }

        output.write("content.opf", content_opf(document, self.cover.as_ref()).as_bytes())?;
        output.write(NAV_PATH, nav_xhtml(document).as_bytes())?;
        output.write(NCX_PATH, toc_ncx(document).as_bytes())
    }
}

/// Returns `document` with images that an EPUB can contain. Older readers cannot display WebP, so a
/// WebP image is redrawn as PNG when it has transparency and as JPEG otherwise. Its path gets that
/// extension, and the content refers to it there. An image that cannot be decoded is kept
/// unchanged.
fn with_readable_images(document: &Document) -> Cow<'_, Document> {
    if !document.assets.iter().any(|asset| asset.mime_type == MimeType::WEBP) {
        return Cow::Borrowed(document);
    }
    let mut readable = document.clone();
    let mut moved = HashMap::new();
    for asset in readable
        .assets
        .iter_mut()
        .filter(|asset| asset.mime_type == MimeType::WEBP)
    {
        if let Some((data, mime_type)) = redrawn(&asset.data) {
            let stem = asset.path.strip_suffix(".webp").unwrap_or(&asset.path);
            let path = format!("{}.{}", stem, mime_type.extension());
            moved.insert(std::mem::replace(&mut asset.path, path.clone()), path);
            asset.data = data;
            asset.mime_type = mime_type;
        }
    }
    fn showing(sections: &mut [Section], moved: &HashMap<String, String>) {
        for section in sections {
            visit_inlines_mut(&mut section.blocks, &mut |inline| {
                if let Inline::Image {
                    source: ImageSource::Asset { path },
                    ..
                } = inline
                {
                    if let Some(to) = moved.get(path.as_str()) {
                        *path = to.clone();
                    }
                }
            });
            showing(&mut section.sections, moved);
        }
    }
    showing(&mut readable.sections, &moved);
    Cow::Owned(readable)
}

/// Redraws a WebP image as PNG when it has transparency and as JPEG otherwise, and returns it with
/// its type.
fn redrawn(webp: &[u8]) -> Option<(Vec<u8>, MimeType)> {
    let picture = image::load_from_memory_with_format(webp, image::ImageFormat::WebP).ok()?;
    let mut redrawn = std::io::Cursor::new(Vec::new());
    if picture.color().has_alpha() {
        picture.write_to(&mut redrawn, image::ImageFormat::Png).ok()?;
        Some((redrawn.into_inner(), MimeType::PNG))
    } else {
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut redrawn, 90);
        picture.to_rgb8().write_with_encoder(encoder).ok()?;
        Some((redrawn.into_inner(), MimeType::JPEG))
    }
}

/// Returns the cover image for an EPUB: `data`, a PNG, JPEG or SVG image, as its file `extension`
/// specifies.
pub fn cover(extension: &str, data: Vec<u8>) -> Result<Asset> {
    let extension = extension.to_lowercase();
    let mime_type = MimeType::of_extension(&extension)
        .filter(|mime_type| !matches!(mime_type, MimeType::GIF | MimeType::WEBP))
        .ok_or_else(|| Error::new(format!("The type of the cover image: {} is not supported", extension)))?;
    Ok(Asset {
        path: format!("cover.{}", extension),
        mime_type,
        data,
    })
}

/// Reads the cover image for an EPUB from a PNG, JPEG or SVG file.
pub fn cover_from_file(file: &str) -> Result<Asset> {
    let path = Path::new(file);
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    let data =
        std::fs::read(path).map_err(|e| Error::new(format!("Could not read the cover image {}: {}", file, e)))?;
    cover(extension, data)
}

/// Writes a document as an EPUB file: its package, zipped.
pub struct Epub {
    pub package: EpubPackage,
}

impl RendererPlugin for Epub {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "epub".to_string(),
            name: "EPUB (.epub)".to_string(),
            description: "EPUB 3 e-book with table of contents, styles, MathML, and cover".to_string(),
            icon: None,
            version: env!("CARGO_PKG_VERSION").to_string(),
            approved_deps: vec![],
        }
    }

    /// Writes the EPUB file, named after the book.
    fn render(
        &self,
        document: &Document,
        _: &dyn CapabilitiesProvider,
        output: &mut dyn RendererPluginOutput,
    ) -> Result<Rendering> {
        let mut zip = ZipArchive::new();
        self.package.lay_out(document, &mut zip)?;
        output.write(
            &format!("{}.epub", safe_export_stem(&document.details.title)),
            &zip.finish()?,
        )?;
        Ok(Rendering::at(output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::Memory;
    use rknit_api::ir::{Attribution, Details};

    #[test]
    fn a_package_is_well_formed_whatever_its_book_says_and_a_section_without_a_title_is_named_by_its_place() {
        // Control characters that XML cannot represent, and quotes
        let document = Document {
            identifier: "id-\"1\"\u{2}".to_string(),
            details: Details {
                title: "Tom's \u{1}<Book>".to_string(),
                ..Default::default()
            },
            sections: vec![
                Section {
                    title: "It's \u{1}\"so\" <b>".to_string(),
                    attribution: Attribution {
                        source: "https://example.com/a\u{8}?q=\"x\"".to_string(),
                        author: "O'Neil\u{1f}".to_string(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Section {
                    title: " ".to_string(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut memory = Memory::default();
        EpubPackage {
            css: String::new(),
            cover: None,
        }
        .lay_out(&document, &mut memory)
        .unwrap();
        let file = |path: &str| String::from_utf8(memory.files[path].clone()).unwrap();

        let first = file("Texts/file-1.html");
        assert!(first.contains("<title>It's \"so\" &lt;b&gt;</title>"), "{}", first);
        assert!(
            first.contains(r#"<a href="https://example.com/a?q=&quot;x&quot;">example.com</a>"#),
            "{}",
            first
        );
        assert!(first.contains(r#"<span class="author">O'Neil</span>"#), "{}", first);
        // A section with no content states that it has none
        assert!(
            first.contains("</div>\n<div>This page has no content.</div>\n    </body>"),
            "{}",
            first
        );
        assert!(file("Texts/file-2.html").contains("<title>Section 2</title>\n"));
        assert!(file("Texts/file-2.html").contains("<h1 class=\"title_head\">Section 2</h1>\n"));

        let nav = file("nav.xhtml");
        assert!(nav.contains("<title>Tom's &lt;Book&gt;</title>"), "{}", nav);
        assert!(
            nav.contains(r#"<li><a href="Texts/file-1.html">It's "so" &lt;b&gt;</a></li>"#),
            "{}",
            nav
        );
        assert!(
            nav.contains(r#"<li><a href="Texts/file-2.html">Section 2</a></li>"#),
            "{}",
            nav
        );
        let ncx = file("toc.ncx");
        assert!(
            ncx.contains(r#"<meta content="id-&quot;1&quot;" name="dtb:uid"/>"#),
            "{}",
            ncx
        );
        assert!(
            ncx.contains("<docTitle><text>Tom's &lt;Book&gt;</text></docTitle>"),
            "{}",
            ncx
        );
        assert!(ncx.contains("<text>Section 2</text>"), "{}", ncx);
        let opf = file("content.opf");
        assert!(
            opf.contains(r#"<dc:identifier id="bookid">id-"1"</dc:identifier>"#),
            "{}",
            opf
        );
        assert!(opf.contains("<dc:title>Tom's &lt;Book&gt;</dc:title>"), "{}", opf);
    }
}
