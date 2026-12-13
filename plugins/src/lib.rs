//! ReadKnit's ten built-in export formats, grouped by use case (`Reading`,
//! `Embedding / LLM-Friendly`, `PKB`, and `Cloud Docs`). Clients configure
//! them via [`Settings`] and register them with [`plugins`].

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

/// Display groups for organizing export formats in clients.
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
    /// Subdirectory name used for this group when exporting multiple formats together.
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

/// User-configured export settings passed to ReadKnit's built-in plugins.
pub struct Settings<'a> {
    /// Custom CSS appended to the built-in EPUB reader stylesheet.
    pub css: String,
    /// Optional EPUB cover image asset.
    pub cover: Option<Asset>,
    /// Chunking options for embedding exports (token budget, overlap, heading breadcrumbs, and image descriptions).
    pub chunks: ChunkConfig,
    /// Tokenizer used to count tokens during embedding chunking.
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

/// Returns all ten built-in plugins in display order, paired with their export group.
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
