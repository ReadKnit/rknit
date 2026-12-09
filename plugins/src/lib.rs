//! The plugins bundled with ReadKnit's Rust clients: its ten formats, with one module for each kind
//! of format. A client registers them, the same way a browser client registers the scripts it
//! ships. A client passes them its own settings (`Settings`) and lists them in their groups
//! (`Reading`, `Embedding / LLM-Friendly`, `PKB`, and `Cloud Docs`). Each plugin defines its
//! format's name and what it writes.

pub mod chunks;
pub mod epub;
pub mod html;
pub mod jsonl;
pub mod markdown;
pub mod pkb;

use chunks::{ChunkConfig, Chunks, HeuristicTokenizer, Tokenizer};
use epub::{Epub, EpubPackage};
use html::StandaloneHtml;
use jsonl::Jsonl;
use markdown::MarkdownFolder;
use pkb::{LogseqPages, NotionZip, ObsidianVault, RoamJson, TextPack};
use rknit_api::ir::Asset;
use rknit_api::plugin::RendererPlugin;

/// The groups in which a client lists the formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportGroupId {
    /// A. Reading (`epub`, `markdown`)
    Reading,
    /// B. Embedding / LLM-Friendly (`jsonl`, `chunks`)
    Embedding,
    /// C. Personal Knowledge Bases (`obsidian`, `textpack`, `logseq`, `roam`)
    Pkb,
    /// D. Cloud Docs (`notion`, `html`)
    CloudDocs,
}

impl ExportGroupId {
    /// Returns the name of the folder that contains the group's formats when they are exported
    /// together.
    pub fn folder_name(self) -> &'static str {
        match self {
            ExportGroupId::Reading => "reading",
            ExportGroupId::Embedding => "embedding",
            ExportGroupId::Pkb => "pkb",
            ExportGroupId::CloudDocs => "cloud-docs",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ExportGroupId::Reading => "Reading",
            ExportGroupId::Embedding => "Embedding / LLM-Friendly",
            ExportGroupId::Pkb => "PKB",
            ExportGroupId::CloudDocs => "Cloud Docs",
        }
    }
}

/// The client-specific settings that a client passes to ReadKnit's plugins, as its user set them.
pub struct Settings<'a> {
    /// The book's custom CSS, which the EPUB applies on top of the reader stylesheet
    pub css: String,
    /// The cover of the EPUB
    pub cover: Option<Asset>,
    /// The sizes of the embedding chunks
    pub chunks: ChunkConfig,
    /// The tokenizer that counts the tokens of the embedding chunks
    pub tokenizer: &'a dyn Tokenizer,
}

impl Default for Settings<'_> {
    fn default() -> Self {
        Settings {
            css: String::new(),
            cover: None,
            chunks: ChunkConfig::default(),
            tokenizer: &HeuristicTokenizer,
        }
    }
}

/// Returns ReadKnit's plugins in the order a client lists them, each with the group it is listed
/// in.
pub fn plugins<'a>(settings: Settings<'a>) -> Vec<(ExportGroupId, Box<dyn RendererPlugin + 'a>)> {
    let Settings {
        css,
        cover,
        chunks,
        tokenizer,
    } = settings;
    vec![
        (
            ExportGroupId::Reading,
            Box::new(Epub {
                package: EpubPackage { css, cover },
            }),
        ),
        (ExportGroupId::Reading, Box::new(MarkdownFolder)),
        (ExportGroupId::Embedding, Box::new(Jsonl)),
        (ExportGroupId::Embedding, Box::new(Chunks::new(chunks, tokenizer))),
        (ExportGroupId::Pkb, Box::new(ObsidianVault)),
        (ExportGroupId::Pkb, Box::new(TextPack)),
        (ExportGroupId::Pkb, Box::new(LogseqPages)),
        (ExportGroupId::Pkb, Box::new(RoamJson)),
        (ExportGroupId::CloudDocs, Box::new(NotionZip)),
        (ExportGroupId::CloudDocs, Box::new(StandaloneHtml)),
    ]
}

/// Returns the plugin in `plugins` whose id is `id`.
pub fn plugin_named<'a, 'p>(
    plugins: &'p [(ExportGroupId, Box<dyn RendererPlugin + 'a>)],
    id: &str,
) -> Option<&'p (dyn RendererPlugin + 'a)> {
    plugins
        .iter()
        .map(|(_, plugin)| plugin.as_ref())
        .find(|plugin| plugin.metadata().id == id)
}
