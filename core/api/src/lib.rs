//! Core interfaces shared across ReadKnit components. This crate defines
//! types and traits only; implementations live in downstream crates.
//!
//! - `ir`: content intermediate representation—plain, serializable data
//!   produced by sources, stored by the library, and consumed by renderers.
//! - `contract`: traits and shared helpers (`Source`, `Output`, progress
//!   reporting, error types, link localization, and zip archiving).
//! - `plugin`: the renderer plugin contract (`PluginMetadata` and
//!   `RendererPlugin`).
//!
//! Sources and plugins depend only on this crate. The core crate names no
//! plugin and interacts with sources through the `Source` trait.

pub mod contract;
pub mod ir;
pub mod plugin;
