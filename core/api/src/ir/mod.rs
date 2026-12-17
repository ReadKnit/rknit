mod content;

pub use content::*;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Details {
    pub title: String,
    pub author: String,
    pub publisher: String,
    pub description: String,
    pub lang_code: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Date {
    pub day: u8,
    pub month: u8,
    pub year: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum MimeType {
    PNG,
    JPEG,
    SVG,
    GIF,
    WEBP,
}

impl MimeType {
    pub const ALL: [MimeType; 5] = [
        MimeType::PNG,
        MimeType::JPEG,
        MimeType::SVG,
        MimeType::GIF,
        MimeType::WEBP,
    ];

    pub fn to_str(&self) -> &'static str {
        match self {
            MimeType::PNG => "image/png",
            MimeType::JPEG => "image/jpeg",
            MimeType::SVG => "image/svg+xml",
            MimeType::GIF => "image/gif",
            MimeType::WEBP => "image/webp",
        }
    }

    pub fn named(name: &str) -> Option<MimeType> {
        Self::ALL.iter().copied().find(|mime_type| mime_type.to_str() == name)
    }

    pub fn extension(&self) -> &'static str {
        match self {
            MimeType::PNG => "png",
            MimeType::JPEG => "jpg",
            MimeType::SVG => "svg",
            MimeType::GIF => "gif",
            MimeType::WEBP => "webp",
        }
    }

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    pub path: String,
    pub mime_type: MimeType,
    #[serde(with = "serde_bytes")]
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Attribution {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub site: String,
    #[serde(default)]
    pub published: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub language: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub title: String,
    pub attribution: Attribution,
    pub blocks: Vec<Block>,
    pub sections: Vec<Section>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Missing {
    pub address: String,
    pub kind: MissingKind,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingKind {
    Page,
    Image,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub details: Details,
    pub identifier: String,
    pub date: Date,
    pub sections: Vec<Section>,
    pub assets: Vec<Asset>,
    pub missing: Vec<Missing>,
    #[serde(default)]
    pub reserved: Vec<Reservation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reservation {
    pub site: String,
    pub file: String,
}
