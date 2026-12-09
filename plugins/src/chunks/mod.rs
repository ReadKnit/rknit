//! Embedding-ready AST chunk exporter.
//!
//! Splits `rknit_api::ir::Document` sections over their typed block structure
//! with configurable `max_tokens`, `overlap_tokens`, heading breadcrumb
//! injection, image `alt` inclusion, and runtime-loaded tokenizers.

mod chunker;
mod registry;
mod tokenizer;

pub use chunker::{chunk_document, Chunk, ChunkConfig, ChunkImage, Chunks};
pub use registry::{
    load_spec_uncached, resolve_tokenizer_spec, tokenizer_presets, ResolvedTokenizer, TokenizerCache, TokenizerPreset,
};
pub use tokenizer::{
    load_tokenizer, load_tokenizer_auto, HeuristicTokenizer, HfJsonTokenizer, TiktokenTokenizer, Tokenizer,
    TokenizerFormat,
};
