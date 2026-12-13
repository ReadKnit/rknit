# Export Plugins (`rknit-plugins`)

Every ReadKnit export format is a plugin implementing the contract defined in [rknit-api](https://github.com/ReadKnit/rknit/tree/main/core/api). Rust clients (`rknit` CLI, MCP server, Swift bindings) use the built-in plugins in this crate; the Chrome extension ships the same ten formats in JavaScript from [ReadKnit/js-plugins](https://github.com/ReadKnit/js-plugins).

## Built-In Formats

Call `plugins(settings)` to obtain all ten plugins in display order (*Reading*, *Embedding / LLM-Friendly*, *PKB*, *Cloud Docs*), or `plugin_named(id, settings)` to look up a plugin by ID.

| Module | Formats |
|---|---|
| `epub` | EPUB 3 (`Epub`, `EpubPackage`) with MathML, light/dark reader styles, custom CSS, and optional PNG/JPEG/SVG cover |
| `markdown` | CommonMark + GFM tables/strikethrough (`MarkdownFolder` with `README.md` TOC and local images; `Markdown` for single sections) |
| `jsonl` | One JSON record per section with plain text, XHTML, and metadata |
| `chunks` | Block-aware `.chunks.jsonl` passages sized with heuristic, `.tiktoken`, or Hugging Face `tokenizer.json` tokenizers (`TokenizerCache` downloads vocabularies on demand; none are bundled) |
| `pkb` | Obsidian/Foam vault (`ObsidianVault`), TextBundle v2 `.textpack` (`TextPack`), Logseq graph (`LogseqPages`), Roam Research JSON (`RoamJson`), and Notion Markdown+CSV archive (`NotionZip`) |
| `html` | Well-formed XHTML (`Html`) and self-contained single-file HTML for Google Docs and Confluence (`StandaloneHtml`) |

## Writing a JavaScript Plugin

A JavaScript plugin sets `module.exports` to `{ metadata, render }`. Plugins run in an isolated wrapper with `(module, exports, require)`—with no `import`, DOM, or direct network access. Client-specific UI options are exported alongside `metadata` and `render` under a client key (such as `chrome`).

```js
const metadata = {
  id: "outline",
  name: "Outline",
  description: "Nested section titles exported as plain text.",
  version: "1.0.0",
};

function render(document, capabilities, output) {
  const lines = (sections, depth) =>
    sections.flatMap((section) => ["  ".repeat(depth) + section.title, ...lines(section.sections, depth + 1)]);
  output.write("outline.txt", lines(document.sections, 0).join("\n") + "\n");
}

module.exports = { metadata, render };
```

### Metadata Fields

| Field | Description |
|---|---|
| `id` | Lowercase ASCII letters, digits, and `-`, starting with a letter |
| `name` | Short display name |
| `description` | One- or two-sentence summary |
| `icon` | Optional SVG or PNG Base64 `data:` URI |
| `version` | Author-defined version string |
| `approved_deps` | Optional external data dependencies requiring user approval |

Each entry in `approved_deps` has the shape `{ id, dependency: { asset_download: { asset_type, source } } }`, where `asset_type` is `media`, `json`, or `text`, and `source` is `{ url }`, `{ user_selected_url }`, or `{ options_from_website }`. Dependency URLs must use `https://` (`http://` is permitted only for loopback hosts: `localhost`, `127.0.0.1`, `[::1]`). Validate metadata with `PluginMetadata::check` (`checkPluginMetadata` in `rknit-wasm`).

### `render(document, capabilities, output)`

- **`document`:** Stored IR document containing `details`, `identifier`, `date`, nested `sections` (`title`, `attribution`, `blocks`, `sections`), `assets` (array of `{ path, mime_type, data }`), `missing`, and `reserved` (`[{ site, file }]`).
- **`capabilities.downloader(id)`:** Returns `{ download() }` for an approved dependency's cached bytes.
- **`output.write(path, data)` / `output.zip(path, files)`:** Writes UTF-8 strings, byte arrays, or ordered ZIP archives. A single top-level file (no `/`) is saved directly under that name; multiple files or nested paths are zipped automatically.

## License

Released under the [MIT License](LICENSE).
