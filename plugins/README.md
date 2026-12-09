# Plugins

A plugin renders a document to an output, using the dependencies the user approved for it. Every renderer is a plugin. A client registers the plugins it exports with, written in whatever language its runtime runs. The plugins themselves belong to their client:

- The Chrome extension's plugins are scripts, in [js-plugins](https://github.com/ReadKnit/js-plugins): ReadKnit's ten formats and the library they share. The extension ships with them and installs a later version from that repository when its user chooses to ([how it runs them](https://github.com/ReadKnit/chrome-extension/blob/main/PLUGINS.md)).
- The Rust clients (the command line, the MCP server, the Swift binding) register the same ten formats, written in Rust. They are this folder's crate, `rknit-plugins` ([below](#readknits-own-in-rust)).

The contract is defined in [plugin.rs](https://github.com/ReadKnit/rknit/blob/main/core/api/src/plugin.rs) of the [rknit-api](https://github.com/ReadKnit/rknit/tree/main/core/api) crate. It has two parts:

- `PluginMetadata`: what the user sees of the plugin, and the dependencies the user approves for it;
- `RendererPlugin`: `metadata()` and `render(document, capabilities, output)`. `render` receives the document as ReadKnit stores it, the capabilities for what the user approved, and the output it writes to.

The declarations of [rknit-wasm](https://github.com/ReadKnit/rknit/tree/main/bindings/wasm) give the contract's types for JavaScript (`ReadKnitPlugin`, `PluginMetadata`, `PluginCapabilities`, `PluginOutput`, `Document`, `Block`, `Inline`).

## A plugin

A plugin is a script that sets `module.exports` to its metadata and its render function. It uses only JavaScript's built-in objects and what its client provides through `require` (no `import`, no page, no network), so a browser's sandboxed page runs it the same way Node does. A client runs the script as the body of a function with the parameters `module`, `exports` and `require`.

Anything specific to a client (a library its plugins share, the user's settings, a book's styling) is provided by that client through `require` and is not part of the contract. Anything a client needs from a plugin beyond the contract (where it lists the format, the options it shows for it) is exported by the script next to its metadata and render function, under the client's name. No other client reads that export. The Chrome extension's name is `chrome`.

```js
const metadata = {
  id: "outline",
  name: "Outline",
  description: "The titles of the sections, nested as the book nests them",
  version: "1.0.0",
};

function render(document, capabilities, output) {
  const lines = (sections, depth) =>
    sections.flatMap((section) => ["  ".repeat(depth) + section.title, ...lines(section.sections, depth + 1)]);
  output.write("outline.txt", lines(document.sections, 0).join("\n") + "\n");
}

module.exports = { metadata, render };
```

If `render` throws, the export fails with that error.

## The metadata

| Field | |
|---|---|
| `id` | The plugin's id: lowercase letters, digits and `-`, starting with a letter |
| `name` | The name users know the format by, in a few words |
| `description` | A description of the format, in a sentence or two |
| `icon` | An SVG or PNG image, as a base64 `data:` URI (`data:image/svg+xml;base64,...`); optional |
| `version` | The plugin's version, in its author's numbering |
| `approved_deps` | The plugin's dependencies, which the user approves when adding the plugin; optional |

A dependency is `{id, dependency: {asset_download: {asset_type, source}}}`: an asset to download, of type `media`, `json` or `text`, from one of these sources:

- `{url}`: the given URL;
- `{user_selected_url}`: a URL that the user enters; the text describes what to enter;
- `{options_from_website}`: one of the URLs that the page at the given URL links to, chosen by the user.

A URL must use https (http is allowed only for this computer: `localhost`, `127.0.0.1`, `[::1]`). A download is data that a plugin reads, never code that it runs.

Metadata with a field that the contract does not define cannot be read. `check` rejects metadata that breaks these rules or names a dependency twice. Both errors state the reason.

## What a plugin is handed

- `document`: the document as ReadKnit stores it. It contains:
  - its `details` (`title`, `author`, `publisher`, `description`, `lang_code`);
  - its `sections`, nested, each with its `title`, its `attribution` (`source`, `author`, `site`, `published`, `description`, `language`), its `blocks` and its child `sections`;
  - its `assets`, which are the images, keyed by `path`, each with its `mime_type` and its `data` (a `Uint8Array`);
  - what is `missing`.

  The content consists of headings, paragraphs, lists, quotes, code, definitions, tables and rules. These contain text, styles, code, links, images, line breaks, anchors and formulas (`Block` and `Inline` in the declarations). A link keeps the URL that its page gave it. A plugin names its own files, so it points a link that targets a section's page (`attribution.source`, without its fragment) at the file it writes for that section.
- `capabilities.downloader(id)`: returns the asset approved as `id`. Its `download()` returns the asset's bytes, as the client downloaded and stored them. A plugin that requests an asset that was not approved fails.
- `output.write(path, data)`: writes a file from text or bytes. `output.zip(path, files)` writes `files` (each a `[path, data]` pair), zipped in the given order, as the file at `path` (an EPUB, a TextPack).

A client saves what the plugin wrote. A single file is saved under the name the plugin gave it. Several files are saved in a zip named after the document and the plugin's id.

The output of several plugins is saved as one zip (`exportPlugins`). Each plugin's output goes in the folder the client specifies for it: a single file under the name the plugin gave it, several files in a folder named after the plugin's id.

## Trying a plugin

With [rknit-wasm](https://github.com/ReadKnit/rknit/tree/main/bindings/wasm):

```js
// A script's exports; `require` is what the client gives its plugins
const loaded = (source) => {
  const module = { exports: {} };
  new Function("module", "exports", "require", source)(module, module.exports, require);
  return module.exports;
};
const plugin = loaded(source);
checkPluginMetadata(plugin.metadata);           // throws why, if it isn't the contract's
library.exportPlugin(id, plugin, { words: bytes }); // {filename, bytes}
```

`exportPlugin` runs `render` synchronously. The Chrome extension runs `render` in its sandbox, and the engine waits for the sandbox to finish.

## ReadKnit's own, in Rust

`rknit-plugins` contains the ten formats. Each is a plugin and depends only on [rknit-api](https://github.com/ReadKnit/rknit/tree/main/core/api). `plugins(settings)` returns the ten plugins in the order and the groups a client lists them in (Reading, Embedding / LLM-Friendly, PKB, Cloud Docs). The plugins receive the client's `Settings`: the EPUB's CSS and cover, and the chunks' sizes and tokenizer. `plugin_named` returns the plugin for a format's name. Each plugin defines its format's name and what it writes, and the core exports with whatever plugins are registered ([rknit-core](https://github.com/ReadKnit/rknit/tree/main/core/core) `export`).

| Module | Contents |
|---|---|
| `html` | `Html` writes blocks as well-formed XHTML, which an EPUB's chapter files require and every HTML reader accepts. The caller specifies where links and images point, and a formula is written as MathML. The EPUB and JSONL plugins write their content with it. `StandaloneHtml` is the single HTML file for Google Docs and Confluence |
| `epub` | An EPUB 3. `EpubPackage { css, cover }` lays the package out as files: the chapters as XHTML, the reader stylesheet (`reader.css`, light and dark) and the book's own CSS, the images, `content.opf`, `nav.xhtml` and `toc.ncx`. A WebP image, which older readers cannot display, is re-encoded as PNG when it has transparency and as JPEG otherwise. A preview shows the same package. `Epub { package }` zips it into one file, and the same document always produces the same bytes. `cover(extension, data)` and `cover_from_file` create the optional cover from a PNG, JPEG or SVG image |
| `markdown` | CommonMark, with GFM tables. `MarkdownFolder` writes a folder: `README.md` with the table of contents, one `NN-title.md` per section in reading order with links to the previous and next sections, and the images alongside. `Markdown` writes blocks as Markdown text, for a caller that needs the text of one section (the command line's `read`, the MCP server's `read_section`). A formula is written as its TeX between `$` |
| `jsonl` | One file with one record per section, in reading order. A record has the section's `title`, `by_line`, `display_order`, `source_url` and `published`, the book's `book_title` and `book_author`, and the content in two forms, as `text` and as `html` |
| `chunks` | Retrieval-ready embedding chunks (`Chunk` records, as `.jsonl`). Chunks are cut along the content's blocks, without first flattening tables, code fences, math, definitions or section anchors. The crate contains no tokenizer vocabulary. `Tokenizer` counts and slices tokens. `HeuristicTokenizer` is the default and downloads nothing. `TiktokenTokenizer` and `HfJsonTokenizer` count with the vocabulary of a `.tiktoken` or HuggingFace `tokenizer.json` file that the user downloaded. Their counts are close to each model's reference tokenizer but not identical; `src/chunks/tokenizer.rs` documents the differences. `tokenizer_presets` and `TokenizerCache` list, download and store the vocabularies in the `tokenizers` folder next to the library file, or in the folder named by `READKNIT_TOKENIZERS` |
| `pkb` | Formats that note-taking apps import. `ObsidianVault`: an Obsidian or Foam vault, with YAML frontmatter, an `_Index.md` map of content, wikilinks and image embeds. `TextPack`: a TextBundle v2 `.textpack` for Bear, Ulysses, Craft, Marked 2, Zettlr and iA Writer. `LogseqPages`: a Logseq graph of pages and assets. `RoamJson`: Roam Research's import JSON, with block references. `NotionZip`: Notion's "Markdown & CSV" archive, with nested subpages and a `Chapters.csv` index |

`cargo test -p rknit-plugins` runs:

- each module's tests;
- a comparison of the EPUB package's files and the zip against `fixtures/test_book`;
- the end-to-end test, which reads each site in [fixtures](https://github.com/ReadKnit/rknit/tree/main/fixtures) once and checks the document and every plugin, individually and all together.

The EPUBs are validated with EPUBCheck, which must be on the PATH (`brew install epubcheck`).
