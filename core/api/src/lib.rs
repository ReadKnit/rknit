//! The interfaces that ReadKnit's components are written against. This crate
//! contains the interfaces only, not the code that does the work.
//!
//! - `ir`: the content IR, which is plain storable data. A source reads its
//!   input into the IR, the library stores it, and a renderer writes it out.
//! - `contract`: the interfaces the core uses to reach its components,
//!   defined over the IR. A `Source` reads an input into a `Document`, and a
//!   renderer writes a document to an `Output`. It also contains the document
//!   helpers that sources and renderers share.
//! - `plugin`: the plugin contract, which every renderer implements: its
//!   metadata and `RendererPlugin`.
//!
//! A source and a plugin depend only on this crate. The core does not name
//! any source or plugin.

pub mod contract;
pub mod ir;
pub mod plugin;
