use super::{chapter_rel_path, BOOK_CSS_PATH, NAV_PATH, NCX_PATH, READER_CSS_PATH};
use crate::html::escaped;
use rknit_api::contract::{sections_in_order, visit_inlines};
use rknit_api::ir::{Asset, Document, Inline};

struct ItemsStringContent {
    manifest_items_str: String,
    spine_items_str: String,
}

const COVER_IMAGE_ID: &str = "cover-image";
const XHTML_MEDIA_TYPE: &str = "application/xhtml+xml";
const CSS_MEDIA_TYPE: &str = "text/css";

fn get_items_strings(document: &Document, cover: Option<&Asset>) -> ItemsStringContent {
    let mut manifest_items_str = String::new();
    let mut spine_items_str = String::new();
    let sections = sections_in_order(document);
    for (order, section) in (1..).zip(&sections) {
        // A reading system renders a chapter's MathML only when the package declares that the
        // chapter has some
        let mut has_math = false;
        visit_inlines(&section.blocks, &mut |inline| {
            has_math |= matches!(inline, Inline::Math { .. })
        });
        manifest_items_str.push_str(&format!(
            "\n\t<item id=\"entry-{}\" href=\"{}\" media-type=\"{}\"{} />",
            order,
            chapter_rel_path(order as u16),
            XHTML_MEDIA_TYPE,
            if has_math { " properties=\"mathml\"" } else { "" }
        ));
        spine_items_str.push_str(&format!("\n\t<itemref idref=\"entry-{}\" />", order));
    }
    if let Some(cover) = cover {
        manifest_items_str.push_str(&format!(
            "\n\t<item id=\"{}\" href=\"{}\" media-type=\"{}\" properties=\"cover-image\" />",
            COVER_IMAGE_ID,
            cover.path,
            cover.mime_type.to_str()
        ));
    }
    for (id, path) in [("reader-css", READER_CSS_PATH), ("book-css", BOOK_CSS_PATH)] {
        manifest_items_str.push_str(&format!(
            "\n\t<item id=\"{}\" href=\"{}\" media-type=\"{}\" />",
            id, path, CSS_MEDIA_TYPE
        ));
    }
    for (asset, order) in document.assets.iter().zip(sections.len() + 1..) {
        manifest_items_str.push_str(&format!(
            "\n\t<item id=\"entry-{}\" href=\"{}\" media-type=\"{}\" />",
            order,
            asset.path,
            asset.mime_type.to_str()
        ));
    }
    ItemsStringContent {
        manifest_items_str,
        spine_items_str,
    }
}

/// Returns the package document: the book's details, every file in the package, and the chapters in
/// reading order. It is an EPUB 3 package. For reading systems older than EPUB 3, `toc.ncx` stays
/// alongside the navigation document and the `cover` meta is kept in `<metadata>`.
pub(crate) fn content_opf(document: &Document, cover: Option<&Asset>) -> String {
    let details = &document.details;
    // A reader requires a language. A book that specifies none is treated as English.
    let lang = if details.lang_code.is_empty() {
        "en"
    } else {
        details.lang_code.as_str()
    };
    let date = &document.date;
    let day = format!("{:04}-{:02}-{:02}", date.year, date.month, date.day);
    // EPUB 3 does not allow an empty author, publisher or date, so an unknown one is omitted
    let mut credits = String::new();
    if !details.author.trim().is_empty() {
        credits.push_str(&format!(
            "    <dc:creator id=\"creator\">{}</dc:creator>\n    <meta refines=\"#creator\" property=\"role\" scheme=\"marc:relators\">aut</meta>\n",
            escaped(&details.author, false)
        ));
    }
    if !details.publisher.trim().is_empty() {
        credits.push_str(&format!(
            "    <dc:publisher>{}</dc:publisher>\n",
            escaped(&details.publisher, false)
        ));
    }
    if date.year > 0 {
        credits.push_str(&format!("    <dc:date>{}</dc:date>\n", day));
    }
    let cover_meta = match cover {
        Some(_) => format!("    <meta name=\"cover\" content=\"{}\" />\n", COVER_IMAGE_ID),
        None => String::new(),
    };
    let items = get_items_strings(document, cover);
    format!(
        r###"<?xml version="1.0" encoding="utf-8" standalone="yes"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="bookid" xml:lang="{lang}">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="bookid">{identifier}</dc:identifier>
    <dc:title>{title}</dc:title>
{credits}    <dc:language>{lang}</dc:language>
    <meta property="dcterms:modified">{day}T00:00:00Z</meta>
{cover_meta}  </metadata>

  <manifest>
    <item id="nav" href="{NAV_PATH}" media-type="application/xhtml+xml" properties="nav" />
    <item id="ncx" href="{NCX_PATH}" media-type="application/x-dtbncx+xml" />
    {manifest_items}
  </manifest>
  <spine toc="ncx">
    {spine_items}
  </spine>

</package>"###,
        lang = escaped(lang, true),
        identifier = escaped(&document.identifier, false),
        title = escaped(&details.title, false),
        manifest_items = items.manifest_items_str,
        spine_items = items.spine_items_str,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::epub::test_fixtures::{test_cover, test_document};

    #[test]
    fn the_manifest_lists_every_file_and_the_spine_every_chapter() {
        let document = test_document();
        let items_strings = get_items_strings(&document, Some(&test_cover()));
        assert_eq!(
            r#"
	<item id="entry-1" href="Texts/file-1.html" media-type="application/xhtml+xml" />
	<item id="entry-2" href="Texts/file-2.html" media-type="application/xhtml+xml" />
	<item id="entry-3" href="Texts/file-3.html" media-type="application/xhtml+xml" />
	<item id="entry-4" href="Texts/file-4.html" media-type="application/xhtml+xml" />
	<item id="entry-5" href="Texts/file-5.html" media-type="application/xhtml+xml" />
	<item id="entry-6" href="Texts/file-6.html" media-type="application/xhtml+xml" />
	<item id="entry-7" href="Texts/file-7.html" media-type="application/xhtml+xml" />
	<item id="cover-image" href="images/book.png" media-type="image/png" properties="cover-image" />
	<item id="reader-css" href="Styles/reader.css" media-type="text/css" />
	<item id="book-css" href="Styles/book_stylesheet.css" media-type="text/css" />
	<item id="entry-8" href="images/figure.png" media-type="image/png" />"#,
            items_strings.manifest_items_str
        );
        assert_eq!(
            r#"
	<itemref idref="entry-1" />
	<itemref idref="entry-2" />
	<itemref idref="entry-3" />
	<itemref idref="entry-4" />
	<itemref idref="entry-5" />
	<itemref idref="entry-6" />
	<itemref idref="entry-7" />"#,
            items_strings.spine_items_str
        );
    }

    #[test]
    fn a_package_without_a_cover_names_none() {
        let opf = content_opf(&test_document(), None);
        assert!(!opf.contains("cover"));
        assert!(opf.contains("<dc:language>En</dc:language>"));
    }
}
