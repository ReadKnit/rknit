//! Content intermediate representation (IR). Sources parse input into this
//! representation, the library stores it, and renderers export from it. It
//! consists solely of plain, serializable data—typed blocks and inlines
//! (`content`) with no raw HTML—and preserves source attribution on every
//! section so exported output can cite its origin.

mod content;

pub use content::*;

use serde::{Deserialize, Serialize};

/// Document-level metadata supplied by the user or inferred from the source.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Details {
    pub title: String,
    pub author: String,
    pub publisher: String,
    pub description: String,
    /// BCP 47 language code such as `"en"`, `"nl"`, or `"it"`; empty if unknown.
    pub lang_code: String,
}

/// Calendar date recording when a document was created (all zeros if unknown).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Date {
    pub day: u8,
    pub month: u8,
    pub year: u16,
}

/// Image media types supported for embedded document assets.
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

/// Embedded binary asset (typically an image) referenced from document content
/// by its relative `path`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    /// Forward-slash relative path, such as `Images/chart.png`.
    pub path: String,
    pub mime_type: MimeType,
    /// Raw file bytes as fetched from the source.
    #[serde(with = "serde_bytes")]
    pub data: Vec<u8>,
}

/// Provenance metadata for a section, used for citations and credits.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Attribution {
    /// Source URL (or file path) the section was read from; empty for
    /// engine-generated sections.
    #[serde(default)]
    pub source: String,
    /// Author name reported by the source; empty if unknown.
    #[serde(default)]
    pub author: String,
    /// Site or publication name; empty if unknown.
    #[serde(default)]
    pub site: String,
    /// Publication date as reported by the source (ISO 8601 when available);
    /// empty if unknown.
    #[serde(default)]
    pub published: String,
    /// Summary or description reported by the source; empty if unknown.
    #[serde(default)]
    pub description: String,
    /// Content language code (such as `"en"` or `"pt-BR"`); empty if unknown.
    #[serde(default)]
    pub language: String,
}

/// A titled section (chapter) and its nested subsections. Combining
/// `attribution.source` with a block's anchor produces a direct citation URL.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub title: String,
    pub attribution: Attribution,
    /// Content blocks belonging directly to this section, before subsections.
    pub blocks: Vec<Block>,
    /// Nested subsections in reading order.
    pub sections: Vec<Section>,
}

/// Page or image that failed to download and is retained for later retry.
///
/// - Requested pages are always recorded regardless of error kind, keeping an
///   empty placeholder section in reading order so the user can see why the
///   page failed and retry it.
/// - Images are recorded only when they fail with a transient error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Missing {
    /// Failed URL (a page with an empty placeholder section, or a remote image
    /// left linked to its web URL in the meantime).
    pub address: String,
    pub kind: MissingKind,
    /// Human-readable error message from the most recent attempt.
    pub reason: String,
}

/// Whether a [`Missing`] entry is a page or an image.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingKind {
    /// A page represented by an empty placeholder section.
    Page,
    /// An image still pointing to its remote URL until downloaded.
    Image,
}

/// Complete document representation produced by sources, stored by the library,
/// and passed to renderers. Serializable via serde for crossing worker and
/// process boundaries unchanged.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub details: Details,
    /// Unique document identifier used by formats that require one (such as EPUB).
    pub identifier: String,
    /// Creation date of the document.
    pub date: Date,
    /// Top-level sections in reading order.
    pub sections: Vec<Section>,
    /// Deduplicated embedded image assets referenced by content blocks.
    pub assets: Vec<Asset>,
    /// Failed pages and transient image failures retained for retry.
    pub missing: Vec<Missing>,
    /// Sites that declared AI training or text-and-data-mining reservations
    /// when the document's pages were fetched.
    #[serde(default)]
    pub reserved: Vec<Reservation>,
}

/// Record of a site's opt-out from AI training or text and data mining found
/// during a fetch. Clients can display this notice before exporting a document
/// for AI or embedding workflows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reservation {
    /// Hostname of the site.
    pub site: String,
    /// File declaring the reservation (`robots.txt` or `tdmrep.json`).
    pub file: String,
}
