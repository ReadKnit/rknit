# rknit-api

Core interfaces, intermediate representation (IR), and shared utilities for the ReadKnit engine. Content sources and export plugins depend only on `rknit-api`, while `rknit-core` interacts with them strictly through these traits.

## Modules

- **`ir`:** Format-agnostic document model (`Document`, `Details`, `Section`, `Attribution`, `Block`, `Inline`, `Math`, `Asset`, `Missing`, `Reservation`). Serializable data with no raw HTML.
- **`contract`:** Engine traits (`Source`, `Output`, `ProgressTracker`), built-in trackers (`NullTracker`, `Following`), output sinks (`Disk`, `Memory`, `ZipArchive`), structured errors (`Error`, `ErrorCode`), document traversal helpers (`sections_in_order`, `missing_page`, `plain_text`, `inlines_text`, `visit_inlines`, `anchor_id`), and renderer utilities (`Links`, `slug`, `published`, `source_host`, Base64).
- **`plugin`:** Export plugin contract (`PluginMetadata`, `RendererPlugin`, `CapabilitiesProvider`, `RendererPluginOutput`). See [plugins/README.md](https://github.com/ReadKnit/rknit/tree/main/plugins) for authoring plugins.

## License

Released under the [MIT License](LICENSE).
