//! The content IR. A source reads its input into it, the library stores it,
//! and a renderer writes it out. It is plain, storable data: the content
//! nodes and their attributes, with no behavior. It contains no HTML. Its
//! content is typed blocks and inlines (`content`). Every section records
//! where it was read from, so that anything a renderer produces from it can
//! be attributed.

mod content;

pub use content::*;

use serde::{Deserialize, Serialize};

/// The details of a document as a whole: the values the user sets, or the
/// values its source proposes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Details {
    pub title: String,
    pub author: String,
    pub publisher: String,
    pub description: String,
    /// A language code such as "en", "nl" or "it"; empty when unknown
    pub lang_code: String,
}

/// A calendar date: when a document was created. All zeros when unknown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Date {
    pub day: u8,
    pub month: u8,
    pub year: u16,
}

/// The media type of an asset: the image types a document can contain.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum MimeType {
    PNG,
    JPEG,
    SVG,
    GIF,
    WEBP,
}

impl MimeType {
    /// Every asset type.
    pub const ALL: [MimeType; 5] = [
        MimeType::PNG,
        MimeType::JPEG,
        MimeType::SVG,
        MimeType::GIF,
        MimeType::WEBP,
    ];

    /// Returns the media type string, such as `image/png`.
    pub fn to_str(&self) -> &'static str {
        match self {
            MimeType::PNG => "image/png",
            MimeType::JPEG => "image/jpeg",
            MimeType::SVG => "image/svg+xml",
            MimeType::GIF => "image/gif",
            MimeType::WEBP => "image/webp",
        }
    }

    /// Returns the type whose media type string, as `to_str` writes it, is `name`.
    pub fn named(name: &str) -> Option<MimeType> {
        Self::ALL.iter().copied().find(|mime_type| mime_type.to_str() == name)
    }

    /// Returns the file extension of this type, without the dot.
    pub fn extension(&self) -> &'static str {
        match self {
            MimeType::PNG => "png",
            MimeType::JPEG => "jpg",
            MimeType::SVG => "svg",
            MimeType::GIF => "gif",
            MimeType::WEBP => "webp",
        }
    }

    /// Returns the type of a file `extension`, ignoring case.
    pub fn of_extension(extension: &str) -> Option<MimeType> {
        match extension.to_ascii_lowercase().as_str() {
            "jpeg" => Some(MimeType::JPEG),
            extension => Self::ALL
                .iter()
                .copied()
                .find(|mime_type| mime_type.extension() == extension),
        }
    }
}

/// A file that the content uses (an image), with its bytes. Content refers
/// to it by its `path`, which is also where a renderer that writes files
/// stores it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    /// A relative path with `/` between its folders: `Images/chart.png`
    pub path: String,
    pub mime_type: MimeType,
    /// The file's bytes, as received from the source
    #[serde(with = "serde_bytes")]
    pub data: Vec<u8>,
}

/// The origin of a section's content, used to cite it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Attribution {
    /// The address of the page (or the file) it was read from; empty for
    /// content that the engine generated
    #[serde(default)]
    pub source: String,
    /// The author, as the source names them; empty when unknown
    #[serde(default)]
    pub author: String,
    /// The site or publication it appeared in; empty when unknown
    #[serde(default)]
    pub site: String,
    /// The publication date, as the source states it (ISO 8601 when the
    /// source uses it); empty when unknown
    #[serde(default)]
    pub published: String,
    /// A description of the content, as the source gives it; empty when unknown
    #[serde(default)]
    pub description: String,
    /// The language of the content, such as "en" or "pt-BR"; empty when unknown
    #[serde(default)]
    pub language: String,
}

/// A part of a document with its own title: a chapter, and the sections
/// under it. A block's anchors locate a position inside it, so
/// `attribution.source` with an anchor cites that position.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub title: String,
    pub attribution: Attribution,
    /// The section's own content, which comes before its sub-sections
    pub blocks: Vec<Block>,
    /// The sub-sections, in reading order
    pub sections: Vec<Section>,
}

/// A page or an image that a read could not download, kept for a retry.
///
/// - A page the user requested is kept whatever the cause of the failure. A
///   retry may succeed after a timeout or a server error, and the page keeps
///   its position in the document so that the user can see why it is
///   missing.
/// - An image is kept only when it failed with a transient error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Missing {
    /// The address that failed: a page, which has an empty section as its
    /// placeholder, or an image, which the content shows from the web in the
    /// meantime
    pub address: String,
    pub kind: MissingKind,
    /// The reason for the most recent failure
    pub reason: String,
}

/// The kind of item that a read could not download.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingKind {
    /// A page, which has an empty section as its placeholder
    Page,
    /// An image, which the content shows from the web in the meantime
    Image,
}

/// The data that a source reads and a renderer writes out: the nested
/// sections in reading order, and the files their content uses. It is
/// passed to a client unchanged (through serde) where a read and the
/// library that stores it run separately, as in a browser's workers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub details: Details,
    /// Identifies this document among others, for formats that include an identifier
    pub identifier: String,
    /// When the document was created
    pub date: Date,
    /// In reading order
    pub sections: Vec<Section>,
    /// The images that the content shows, each listed once
    pub assets: Vec<Asset>,
    /// The items that are still to be read. A retry may fetch them
    pub missing: Vec<Missing>,
    /// The sites of its pages that, when the pages were read, reserved them
    /// from AI training or from text and data mining
    #[serde(default)]
    pub reserved: Vec<Reservation>,
}

/// A site's declaration that it reserves its pages from AI training or from
/// text and data mining, as a read found it. A client shows it to the user
/// before a document is sent to a model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reservation {
    /// The site's host
    pub site: String,
    /// The site's file that declares the reservation: `robots.txt` or `tdmrep.json`
    pub file: String,
}
