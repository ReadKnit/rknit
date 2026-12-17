use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<String>,
    #[serde(flatten)]
    pub kind: BlockKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlockKind {
    Heading {
        level: u8,
        content: Vec<Inline>,
    },
    Paragraph {
        content: Vec<Inline>,
    },
    List {
        ordered: bool,
        start: u32,
        items: Vec<Vec<Block>>,
    },
    Quote {
        blocks: Vec<Block>,
    },
    Code {
        language: String,
        text: String,
    },
    Definitions {
        entries: Vec<Definition>,
    },
    Table {
        caption: Vec<Inline>,
        rows: Vec<Vec<Cell>>,
    },
    Rule,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Definition {
    Term { content: Vec<Inline> },
    Description { blocks: Vec<Block> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cell {
    #[serde(default)]
    pub header: bool,
    pub content: Vec<Inline>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Inline {
    Text {
        text: String,
    },
    Styled {
        style: Style,
        content: Vec<Inline>,
    },
    Code {
        text: String,
    },
    Link {
        href: String,
        content: Vec<Inline>,
    },
    Image {
        source: ImageSource,
        alt: String,
    },
    LineBreak,
    Anchor {
        id: String,
    },
    Math {
        mathml: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        tex: String,
        text: String,
        #[serde(default)]
        display: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    Strong,
    Emphasis,
    Strikethrough,
    Superscript,
    Subscript,
    Keyboard,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageSource {
    Asset {
        path: String,
    },
    Remote {
        url: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        smaller: Vec<String>,
    },
}

impl Inline {
    pub fn text(text: impl Into<String>) -> Inline {
        Inline::Text { text: text.into() }
    }
}

impl Block {
    pub fn new(kind: BlockKind) -> Block {
        Block {
            id: None,
            anchors: vec![],
            kind,
        }
    }

    pub fn paragraph(content: Vec<Inline>) -> Block {
        Block::new(BlockKind::Paragraph { content })
    }
}
