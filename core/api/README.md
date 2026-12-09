# rknit-api

This crate defines the interfaces between ReadKnit's parts and contains no implementation. A source or a plugin depends only on this crate. The core names no plugin, and it reaches a source only through the `Source` trait. The crate depends on no other ReadKnit crate.

## `ir`: the content IR

The IR is the format that a source reads its input into, that the library stores, and that a renderer writes out. It is plain, storable data: content nodes and their attributes, with no behavior.

A `Document` contains its `Details`, `Section`s and `Asset`s, and a record of what is `Missing`. A section contains its `Block`s and their `Inline`s. The IR contains no HTML. Every section carries its `Attribution`, which records where the section was read from. The types are described in [CONTEXT.md](https://github.com/ReadKnit/rknit/blob/main/CONTEXT.md), under *The IR*.

## `contract`: what the core reaches its parts through

- **The traits**: `Source` reads an input into a `Document` and reports to a `ProgressTracker` (with `NullTracker` and `Following`, and the read's `Progress` and `Failure`s). A renderer, which is a plugin, writes a document to an `Output` (`Disk`, `Memory`, `ZipArchive`) and returns where it stored the result (`Rendering`).
- **Errors**: `Error { cause, code }`. The `ErrorCode` indicates whether a retry may help.
- **Reading a document**: `sections_in_order`, `missing_page`, `has_no_page`, `plain_text`, `inlines_text`, `visit_inlines`, `anchor_id`.
- **Helpers that renderers share**: `Links` maps each section's page to the file a renderer writes it to. The others are `slug`, `published`, `source_host` and base64.

## `plugin`: the plugin contract

`PluginMetadata` describes what the user sees of a plugin and the dependencies the user approves for it. `RendererPlugin` has two methods: `metadata()` and `render(document, capabilities, output)`. [plugins](https://github.com/ReadKnit/rknit/tree/main/plugins) explains how to write a plugin and contains ReadKnit's built-in plugins.
