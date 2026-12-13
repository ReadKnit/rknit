//! Section content model: structured blocks of inline elements. Prose
//! whitespace is collapsed; code blocks and inline code preserve exact spaces
//! and line breaks.

use serde::{Deserialize, Serialize};

/// A content block along with the section-unique anchor IDs that links and
/// citations can target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    /// The block's own anchor ID, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Additional anchor IDs marking the start of this block (for example,
    /// from wrapper elements or a stripped heading just before it).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<String>,
    #[serde(flatten)]
    pub kind: BlockKind,
}

/// Tagged block variants. Serialized with a snake_case `"type"` field
/// (for example, `{"type": "heading", "level": 2, "content": […]}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlockKind {
    /// Section heading (level 1 through 6).
    Heading { level: u8, content: Vec<Inline> },
    /// Standalone paragraph of inline content.
    Paragraph { content: Vec<Inline> },
    /// Ordered or unordered list; each item contains nested blocks.
    List {
        ordered: bool,
        start: u32,
        items: Vec<Vec<Block>>,
    },
    /// Block quotation.
    Quote { blocks: Vec<Block> },
    /// Preformatted code block (`language` is empty if unspecified).
    Code { language: String, text: String },
    /// Definition list of terms and descriptions in source order.
    Definitions { entries: Vec<Definition> },
    /// Table with optional caption and rows of cells.
    Table { caption: Vec<Inline>, rows: Vec<Vec<Cell>> },
    /// Horizontal thematic break.
    Rule,
}

/// An entry of a definition list: a term, or a description of the terms
/// before it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Definition {
    Term { content: Vec<Inline> },
    Description { blocks: Vec<Block> },
}

/// A table cell. `header` is set when the cell is the header of its column
/// or row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cell {
    #[serde(default)]
    pub header: bool,
    pub content: Vec<Inline>,
}

/// Inline content inside a block: text and the elements embedded in it. In
/// JSON, `type` names the kind in snake case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Inline {
    Text {
        text: String,
    },
    /// Content with a text style, such as bold, emphasis or strikethrough
    Styled {
        style: Style,
        content: Vec<Inline>,
    },
    /// Inline code, with every space preserved
    Code {
        text: String,
    },
    /// `href` is absolute, or the source's original value when it could not be resolved
    Link {
        href: String,
        content: Vec<Inline>,
    },
    /// `alt` is the source's description of the image; empty when the source has none
    Image {
        source: ImageSource,
        alt: String,
    },
    /// A line break inside a block
    LineBreak,
    /// A link target in the middle of a block
    Anchor {
        id: String,
    },
    /// A formula. `mathml` is the content of its `<math>` element, as XML.
    /// `tex` is the TeX source of the formula, when the page provides it.
    /// `text` is the closest plain text, for an output that cannot show
    /// MathML. `display` is set when the formula is on its own line.
    Math {
        mathml: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        tex: String,
        text: String,
        #[serde(default)]
        display: bool,
    },
}

/// The text style of styled content.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    Strong,
    Emphasis,
    Strikethrough,
    Superscript,
    Subscript,
    /// Keys for the reader to press
    Keyboard,
}

/// The location of an image's file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageSource {
    /// One of the document's assets, identified by its path
    Asset { path: String },
    /// An image that the document does not contain, identified by its URL.
    /// `url` is the largest copy. `smaller` lists the other copies, largest
    /// first, as fallbacks
    Remote {
        url: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        smaller: Vec<String>,
    },
}

impl Inline {
    /// Creates inline text from `text`.
    pub fn text(text: impl Into<String>) -> Inline {
        Inline::Text { text: text.into() }
    }
}

impl Block {
    /// Creates a block of `kind` with no name.
    pub fn new(kind: BlockKind) -> Block {
        Block {
            id: None,
            anchors: vec![],
            kind,
        }
    }

    /// Creates a paragraph of `content` with no name.
    pub fn paragraph(content: Vec<Inline>) -> Block {
        Block::new(BlockKind::Paragraph { content })
    }
}
