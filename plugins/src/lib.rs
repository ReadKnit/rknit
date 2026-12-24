pub mod chunks;
pub mod epub;
pub mod html;
pub mod jsonl;
pub mod markdown;
pub mod pkb;
mod sections;

use chunks::{ChunkConfig, Chunks, HeuristicTokenizer, Tokenizer};
use epub::{Epub, EpubPackage};
use html::StandaloneHtml;
use jsonl::Jsonl;
use markdown::MarkdownFolder;
use pkb::{LogseqPages, NotionZip, ObsidianVault, RoamJson, TextPack};
use rknit_api::ir::Asset;
use rknit_api::plugin::RendererPlugin;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportGroupId {
    Reading,
    Embedding,
    Pkb,
    CloudDocs,
}

impl ExportGroupId {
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

pub struct Settings<'a> {
    pub css: String,
    pub cover: Option<Asset>,
    pub chunks: ChunkConfig,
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

pub fn plugin_named<'a, 'p>(
    plugins: &'p [(ExportGroupId, Box<dyn RendererPlugin + 'a>)],
    id: &str,
) -> Option<&'p (dyn RendererPlugin + 'a)> {
    plugins
        .iter()
        .map(|(_, plugin)| plugin.as_ref())
        .find(|plugin| plugin.metadata().id == id)
}
