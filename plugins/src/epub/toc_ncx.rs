use super::{chapter_rel_path, section_label};
use crate::html::escaped;
use rknit_api::ir::{Document, Section};

/// Returns the nav points of `sections`, numbered in reading order starting from `order`, and their
/// greatest depth.
fn nav_points(sections: &[Section], depth: u8, order: &mut u16) -> (String, u8) {
    let mut out = String::new();
    let mut deepest = depth;
    for section in sections {
        let own = *order;
        *order += 1;
        out.push_str(&format!(
            r#"<navPoint id="navPoint{}" playOrder="{}">
        <navLabel>
          <text>{}</text>
        </navLabel>
        <content src="{}" />"#,
            own,
            own,
            escaped(&section_label(section, own), false),
            chapter_rel_path(own),
        ));
        let (inner, inner_depth) = nav_points(&section.sections, depth + 1, order);
        out.push_str(&inner);
        if !section.sections.is_empty() {
            deepest = deepest.max(inner_depth);
        }
        out.push_str(
            "
      </navPoint>",
        );
    }
    (out, deepest)
}

/// Returns the table of contents that reading systems older than EPUB 3 show: the sections, with
/// their nesting.
pub(crate) fn toc_ncx(document: &Document) -> String {
    let (nav_map_items, depth) = nav_points(&document.sections, 1, &mut 1);
    format!(
        r###"<?xml version="1.0" encoding="UTF-8" standalone="no" ?>
<!DOCTYPE ncx PUBLIC "-//NISO//DTD ncx 2005-1//EN" "http://www.daisy.org/z3986/2005/ncx-2005-1.dtd">
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head>
    <meta content="{identifier}" name="dtb:uid"/>
    <meta content="{depth}" name="dtb:depth"/>
    <meta content="-1" name="dtb:totalPageCount"/>
    <meta content="-1" name="dtb:maxPageNumber"/>
  </head>
  <docTitle><text>{title}</text></docTitle>
  <navMap>
    {nav_map_items}
  </navMap>
</ncx>"###,
        identifier = escaped(&document.identifier, true),
        title = escaped(&document.details.title, false),
    )
}

#[cfg(test)]
mod tests {
    use crate::epub::test_fixtures::test_document;
    #[test]
    fn the_table_of_contents_nests_like_the_sections() {
        let actual = super::toc_ncx(&test_document());
        let expected = r#"<?xml version="1.0" encoding="UTF-8" standalone="no" ?>
<!DOCTYPE ncx PUBLIC "-//NISO//DTD ncx 2005-1//EN" "http://www.daisy.org/z3986/2005/ncx-2005-1.dtd">
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head>
    <meta content="unique_id" name="dtb:uid"/>
    <meta content="2" name="dtb:depth"/>
    <meta content="-1" name="dtb:totalPageCount"/>
    <meta content="-1" name="dtb:maxPageNumber"/>
  </head>
  <docTitle><text>My Awesome Generated Epub</text></docTitle>
  <navMap>
    <navPoint id="navPoint1" playOrder="1">
        <navLabel>
          <text>Title of Chapter: 1</text>
        </navLabel>
        <content src="Texts/file-1.html" /><navPoint id="navPoint2" playOrder="2">
        <navLabel>
          <text>Title of Section 1 in Chapter: 1</text>
        </navLabel>
        <content src="Texts/file-2.html" />
      </navPoint><navPoint id="navPoint3" playOrder="3">
        <navLabel>
          <text>Title of Section 2 in Chapter: 1</text>
        </navLabel>
        <content src="Texts/file-3.html" />
      </navPoint><navPoint id="navPoint4" playOrder="4">
        <navLabel>
          <text>Title of Section 3 in Chapter: 1</text>
        </navLabel>
        <content src="Texts/file-4.html" />
      </navPoint>
      </navPoint><navPoint id="navPoint5" playOrder="5">
        <navLabel>
          <text>Title of Chapter: 2</text>
        </navLabel>
        <content src="Texts/file-5.html" /><navPoint id="navPoint6" playOrder="6">
        <navLabel>
          <text>Title of Section 2 in Chapter: 2</text>
        </navLabel>
        <content src="Texts/file-6.html" />
      </navPoint><navPoint id="navPoint7" playOrder="7">
        <navLabel>
          <text>Title of Section 3 in Chapter: 2</text>
        </navLabel>
        <content src="Texts/file-7.html" />
      </navPoint>
      </navPoint>
  </navMap>
</ncx>"#;
        assert_eq!(actual, expected);
    }
}
