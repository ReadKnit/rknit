//! IR → HTML. The output is well-formed XHTML, which EPUB chapter files require and every HTML
//! reader accepts.

mod standalone;

pub use standalone::StandaloneHtml;

use rknit_api::ir::*;

/// The inputs that the HTML of a section's content depends on: the targets of its links and images,
/// which depend on the file the HTML is written to.
pub struct Html<'a> {
    /// Returns a link's `href` for that file
    pub href: &'a dyn Fn(&str) -> String,
    /// Returns an image's `src` for that file, or `None` for an image the file cannot show, which
    /// is then written as a link to the image
    pub image_src: &'a dyn Fn(&ImageSource) -> Option<String>,
}

/// Uses every image's source unchanged: an asset's path, or any other image's URL.
pub fn image_src_as_is(source: &ImageSource) -> Option<String> {
    Some(match source {
        ImageSource::Asset { path } => path.clone(),
        ImageSource::Remote { url, .. } => url.clone(),
    })
}

/// Appends `text` escaped for XML, without the characters that XML does not allow at all.
pub fn push_escaped(text: &str, in_attribute: bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if in_attribute => out.push_str("&quot;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            '\u{FFFE}' | '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
}

/// Returns `text` escaped for XML, as `push_escaped` appends it.
pub fn escaped(text: &str, in_attribute: bool) -> String {
    let mut out = String::with_capacity(text.len());
    push_escaped(text, in_attribute, &mut out);
    out
}

fn attribute(name: &str, value: &str, out: &mut String) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    push_escaped(value, true, out);
    out.push('"');
}

/// Appends an empty element that only marks a position. It is used for an anchor that the element
/// it names cannot carry itself.
fn anchor_marker(element: &str, id: &str, out: &mut String) {
    out.push('<');
    out.push_str(element);
    attribute("id", id, out);
    out.push_str("></");
    out.push_str(element);
    out.push('>');
}

fn style_element(style: Style) -> &'static str {
    match style {
        Style::Strong => "strong",
        Style::Emphasis => "em",
        Style::Strikethrough => "del",
        Style::Superscript => "sup",
        Style::Subscript => "sub",
        Style::Keyboard => "kbd",
    }
}

impl Html<'_> {
    pub fn blocks(&self, blocks: &[Block]) -> String {
        let mut out = String::new();
        self.blocks_into(blocks, &mut out);
        out
    }

    fn blocks_into(&self, blocks: &[Block], out: &mut String) {
        for block in blocks {
            self.block(block, out);
        }
    }

    /// Opens `element` for `block`, with the block's `id`. The block's anchors are written as
    /// markers immediately before it.
    fn open(&self, element: &str, block: &Block, out: &mut String) {
        for id in &block.anchors {
            anchor_marker("div", id, out);
        }
        out.push('<');
        out.push_str(element);
        if let Some(id) = &block.id {
            attribute("id", id, out);
        }
    }

    fn block(&self, block: &Block, out: &mut String) {
        match &block.kind {
            BlockKind::Heading { level, content } => {
                let element = format!("h{}", (*level).clamp(1, 6));
                self.open(&element, block, out);
                out.push('>');
                self.inlines(content, false, out);
                out.push_str(&format!("</{}>", element));
            }
            BlockKind::Paragraph { content } => {
                self.open("p", block, out);
                out.push('>');
                self.inlines(content, false, out);
                out.push_str("</p>");
            }
            BlockKind::List { ordered, start, items } => {
                let element = if *ordered { "ol" } else { "ul" };
                self.open(element, block, out);
                if *ordered && *start != 1 {
                    attribute("start", &start.to_string(), out);
                }
                out.push('>');
                for item in items {
                    out.push_str("<li>");
                    self.item(item, out);
                    out.push_str("</li>");
                }
                out.push_str(&format!("</{}>", element));
            }
            BlockKind::Quote { blocks } => {
                self.open("blockquote", block, out);
                out.push('>');
                self.blocks_into(blocks, out);
                out.push_str("</blockquote>");
            }
            BlockKind::Code { language, text } => {
                self.open("pre", block, out);
                out.push_str("><code");
                if !language.is_empty() {
                    attribute("class", &format!("language-{}", language), out);
                }
                out.push('>');
                push_escaped(text, false, out);
                out.push_str("</code></pre>");
            }
            BlockKind::Definitions { entries } => {
                self.open("dl", block, out);
                out.push('>');
                for entry in entries {
                    match entry {
                        Definition::Term { content } => {
                            out.push_str("<dt>");
                            self.inlines(content, false, out);
                            out.push_str("</dt>");
                        }
                        Definition::Description { blocks } => {
                            out.push_str("<dd>");
                            self.blocks_into(blocks, out);
                            out.push_str("</dd>");
                        }
                    }
                }
                out.push_str("</dl>");
            }
            BlockKind::Table { caption, rows } => {
                self.open("table", block, out);
                out.push('>');
                if !caption.is_empty() {
                    out.push_str("<caption>");
                    self.inlines(caption, false, out);
                    out.push_str("</caption>");
                }
                out.push_str("<tbody>");
                for row in rows {
                    out.push_str("<tr>");
                    for cell in row {
                        let element = if cell.header { "th" } else { "td" };
                        out.push_str(&format!("<{}>", element));
                        self.inlines(&cell.content, false, out);
                        out.push_str(&format!("</{}>", element));
                    }
                    out.push_str("</tr>");
                }
                out.push_str("</tbody></table>");
            }
            BlockKind::Rule => {
                self.open("hr", block, out);
                out.push_str(" />");
            }
        }
    }

    /// Writes an item's leading paragraph as the item's own text, so that the list is as tight as
    /// on the source page.
    fn item(&self, item: &[Block], out: &mut String) {
        let rest = match item.first() {
            Some(Block {
                id,
                anchors,
                kind: BlockKind::Paragraph { content },
            }) => {
                for id in anchors.iter().chain(id) {
                    anchor_marker("span", id, out);
                }
                self.inlines(content, false, out);
                &item[1..]
            }
            _ => item,
        };
        self.blocks_into(rest, out);
    }

    fn inlines(&self, content: &[Inline], in_link: bool, out: &mut String) {
        for inline in content {
            match inline {
                Inline::Text { text } => push_escaped(text, false, out),
                Inline::Styled { style, content } => {
                    let element = style_element(*style);
                    out.push_str(&format!("<{}>", element));
                    self.inlines(content, in_link, out);
                    out.push_str(&format!("</{}>", element));
                }
                Inline::Code { text } => {
                    out.push_str("<code>");
                    push_escaped(text, false, out);
                    out.push_str("</code>");
                }
                // HTML does not allow a link inside a link, so the inner link is written as its
                // text
                Inline::Link { content, .. } if in_link => self.inlines(content, true, out),
                Inline::Link { href, content } => {
                    out.push_str("<a");
                    attribute("href", &(self.href)(href), out);
                    out.push('>');
                    self.inlines(content, true, out);
                    out.push_str("</a>");
                }
                Inline::Image { source, alt } => match (self.image_src)(source) {
                    Some(src) => {
                        out.push_str("<img");
                        attribute("src", &src, out);
                        attribute("alt", alt, out);
                        out.push_str(" />");
                    }
                    None => {
                        let text = if alt.trim().is_empty() { "Image" } else { alt.trim() };
                        let (ImageSource::Remote { url, .. } | ImageSource::Asset { path: url }) = source;
                        if in_link {
                            push_escaped(text, false, out);
                        } else {
                            out.push_str("<a");
                            attribute("href", url, out);
                            out.push('>');
                            push_escaped(text, false, out);
                            out.push_str("</a>");
                        }
                    }
                },
                Inline::LineBreak => out.push_str("<br />"),
                Inline::Anchor { id } => anchor_marker("span", id, out),
                // A reader that does not render MathML displays its text
                Inline::Math {
                    mathml,
                    tex,
                    text,
                    display,
                } => {
                    out.push_str("<math xmlns=\"http://www.w3.org/1998/Math/MathML\"");
                    if *display {
                        attribute("display", "block", out);
                    }
                    attribute("alttext", if tex.is_empty() { text } else { tex }, out);
                    out.push('>');
                    out.push_str(mathml);
                    out.push_str("</math>");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_is_written_as_xhtml() {
        let blocks = vec![
            Block {
                id: Some("intro".to_string()),
                anchors: vec!["top".to_string()],
                kind: BlockKind::Paragraph {
                    content: vec![
                        Inline::text("one"),
                        Inline::LineBreak,
                        Inline::text("two & three\u{a0}"),
                        Inline::Image {
                            source: ImageSource::Asset {
                                path: "Images/a.png".to_string(),
                            },
                            alt: "A \"pic\"".to_string(),
                        },
                    ],
                },
            },
            Block::paragraph(vec![Inline::Image {
                source: ImageSource::Remote {
                    url: "https://cdn.example.com/b.png".to_string(),
                    smaller: vec![],
                },
                alt: String::new(),
            }]),
            Block::new(BlockKind::Code {
                language: "rust".to_string(),
                text: "let a = 1 < 2;\n".to_string(),
            }),
            Block::new(BlockKind::Rule),
        ];
        let html = Html {
            href: &|href| href.to_string(),
            image_src: &|source| match source {
                ImageSource::Asset { path } => Some(format!("../{}", path)),
                ImageSource::Remote { .. } => None,
            },
        };
        assert_eq!(
            html.blocks(&blocks),
            concat!(
                "<div id=\"top\"></div><p id=\"intro\">one<br />two &amp; three\u{a0}",
                "<img src=\"../Images/a.png\" alt=\"A &quot;pic&quot;\" /></p>",
                "<p><a href=\"https://cdn.example.com/b.png\">Image</a></p>",
                "<pre><code class=\"language-rust\">let a = 1 &lt; 2;\n</code></pre><hr />",
            )
        );
    }
}
