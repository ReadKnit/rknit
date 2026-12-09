//! The content of a section: blocks of inline content. Text is stored as
//! readable text with its whitespace collapsed, except in code, where every
//! space and line break is preserved.

use serde::{Deserialize, Serialize};

/// A block of content, with the names that links and citations refer to it
/// by. Each name is unique in its section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    /// The name of the block itself
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Names of the position where the block starts: the names of an element
    /// around the block, or of an element that was omitted just before it
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<String>,
    #[serde(flatten)]
    pub kind: BlockKind,
}

/// The kind of a block, with its content. In JSON, `type` names the kind in
/// snake case: `{"type": "heading", "level": 2, "content": […]}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlockKind {
    /// Level 1 to 6
    Heading { level: u8, content: Vec<Inline> },
    /// A run of inline content on its own
    Paragraph { content: Vec<Inline> },
    /// Each item is a list of blocks. An ordered list counts from `start`
    List {
        ordered: bool,
        start: u32,
        items: Vec<Vec<Block>>,
    },
    /// Content that the source quotes from elsewhere
    Quote { blocks: Vec<Block> },
    /// `language` is empty when the source does not specify one
    Code { language: String, text: String },
    /// Terms and their descriptions, in the order the source gives them
    Definitions { entries: Vec<Definition> },
    /// Rows of cells, with a caption that is empty when the source has none
    Table { caption: Vec<Inline>, rows: Vec<Vec<Cell>> },
    /// A break between two parts of the content: a horizontal rule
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
