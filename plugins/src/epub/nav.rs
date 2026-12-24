use super::{chapter_rel_path, section_label};
use crate::html::escaped;
use rknit_api::ir::{Document, Section};

fn items(sections: &[Section], order: &mut u32, indent: usize, out: &mut String) {
    let pad = "  ".repeat(indent);
    for section in sections {
        *order += 1;
        let own = *order;
        out.push_str(&format!(
            "{pad}<li><a href=\"{}\">{}</a>",
            chapter_rel_path(own),
            escaped(&section_label(section, own), false)
        ));
        if !section.sections.is_empty() {
            out.push_str(&format!("\n{pad}  <ol>\n"));
            items(&section.sections, order, indent + 2, out);
            out.push_str(&format!("{pad}  </ol>\n{pad}"));
        }
        out.push_str("</li>\n");
    }
}

pub(crate) fn nav_xhtml(document: &Document) -> String {
    let lang = if document.details.lang_code.is_empty() {
        "en"
    } else {
        document.details.lang_code.as_str()
    };
    let title = escaped(&document.details.title, false);
    let mut list = String::new();
    items(&document.sections, &mut 0, 3, &mut list);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="{lang}" lang="{lang}">
  <head>
    <meta charset="utf-8" />
    <title>{title}</title>
  </head>
  <body>
    <nav epub:type="toc" id="toc">
      <h1>{title}</h1>
      <ol>
{list}      </ol>
    </nav>
  </body>
</html>"#,
        lang = escaped(lang, true),
    )
}
