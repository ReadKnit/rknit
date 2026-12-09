<p align="center"><img src="branding/readknit.svg" width="128" alt="ReadKnit"></p>

# ReadKnit

ReadKnit turns web pages into books. It finds a site's table of contents, fetches its pages, stores them in a library, and exports a book in ten formats:

- EPUB and Markdown, for reading offline.
- JSONL and embedding chunks, as clean text for a model.
- An Obsidian vault, a TextPack, Logseq pages, Roam JSON or a Notion archive, for a knowledge base.
- A single HTML file, for Google Docs and Confluence.

<p align="center"><img src="docs/rknit.gif" width="880" alt="rknit lists a book's table of contents, fetches its 111 pages, exports it as an EPUB and as Markdown, and searches it"></p>

The recording above fetches [The Rust Programming Language](https://doc.rust-lang.org/book/), which is licensed under the MIT and Apache 2.0 licenses. The long download is sped up.

This repository contains the engine, written in Rust. It consists of the crates that a Rust program imports and `rknit`, the command-line tool and MCP server built on them.

## Install

Cargo builds `rknit` from source. The build requires a current stable Rust toolchain ([rustup](https://rustup.rs)) and a C compiler for SQLite (Xcode's command line tools on a Mac, `build-essential` on Debian and Ubuntu).

```bash
cargo install rknit
```

## Use

Books are stored in one library file. `rknit` uses the file given by `--library` or by the `READKNIT_LIBRARY` environment variable. If neither is set, it uses the Mac app's library file.

```bash
export READKNIT_LIBRARY=~/books.sqlite
```

The following commands fetch a book from a page's table of contents and export it by the id that `fetch` prints (1 in this example):

```bash
rknit toc https://doc.rust-lang.org/book/toc.html
rknit fetch --toc 1 https://doc.rust-lang.org/book/toc.html
rknit export 1 --epub rust-book.epub
```

`rknit help` lists the other commands: `list`, `show`, `search`, `read`, `edit`, `delete`, `retry`, `refetch` and the other nine export formats. [rknit](rknit) describes each command and shows how to configure an assistant's client to run `rknit mcp`.

Fetch only pages that you are allowed to read and intend to read. [LEGAL.md](LEGAL.md) explains who owns the pages, and what ReadKnit does and does not do on a site.

## How it fits together

```mermaid
flowchart LR
    page[A page of a site] -->|tables of contents found| pages[The pages chosen]
    pages -->|fetched and read| library[(The library<br>SQLite)]
    library --> reading[EPUB, Markdown]
    library --> model[JSONL, embedding chunks]
    library --> pkb[Obsidian, TextPack, Logseq,<br>Roam, Notion]
    library --> doc[One HTML file]
```

Every client runs the same engine:

| Client | Repository | Description |
| --- | --- | --- |
| `rknit` | here, [rknit](rknit) | The engine as a command-line tool. `rknit mcp` serves it to assistants |
| Swift package | [swift](https://github.com/ReadKnit/swift) | The engine for Swift, built from this repository's source |
| Mac app | [swiftui](https://github.com/ReadKnit/swiftui) | The library, the New Book screen and fetching from the menu bar. Pages load in a web view, so they are fetched as you see them |
| Chrome extension | [chrome-extension](https://github.com/ReadKnit/chrome-extension) | The same features in Chrome. It fetches pages as you see them and runs the engine as WebAssembly |

The Mac app and `rknit` use the same library file, so each can read, export and refetch a book that the other fetched. The extension keeps its own library in the browser until the library file is shared with it from its Settings (`rknit share`).

## Build from source

```bash
git clone https://github.com/ReadKnit/rknit
cd rknit
cargo build --release
```

The build writes the program to `target/release/rknit`. `cargo install --path rknit` installs it on the PATH.

The tests run against purpose-built test sites ([fixtures](fixtures)) and do not use the network. The EPUB tests require EPUBCheck on the PATH (`brew install epubcheck`).

```bash
cargo test
```

<details>
<summary>The crates</summary>

The engine is one workspace with a folder for each part. [CONTEXT.md](CONTEXT.md) describes the engine in full. [plugins](plugins/README.md) explains how to write an export format as a plugin.

| Folder | Crate | Contents |
| --- | --- | --- |
| core | [rknit-api](core/api) | The interfaces between the parts: the content IR, the contract that a source and a renderer implement (the `Source` trait, a renderer's `Output`), and the plugin contract |
| core | [rknit-core](core/core) | The library (SQLite) and the coordinator. It names no export format |
| sources | [rknit-sources](sources) | The sources that are read into the IR, one module per source. The web is the first: it reads pages and their images into the IR and finds tables of contents |
| plugins | [rknit-plugins](plugins) | ReadKnit's ten export formats, each a plugin: EPUB, Markdown, JSONL, embedding chunks, Obsidian, TextPack, Logseq, Roam, Notion and the single HTML file |
| bindings | [rknit-ffi](bindings/ffi) | The engine for Swift, through UniFFI |
| bindings | [rknit-wasm](bindings/wasm) | The engine for JavaScript, as WebAssembly |
| rknit | [rknit](rknit) | `rknit`, the program that users install: the command-line tool, the MCP server and the native messaging host that a browser runs for its extension |

Readability extraction uses [readable-rs](https://crates.io/crates/readable-rs).

</details>

<details>
<summary>Builds for the other clients</summary>

| Output | Script | Used by |
| --- | --- | --- |
| `ReadKnitFFI.xcframework`, `ReadKnit.swift` | `scripts/build_xcframework.sh` | The Swift package, which runs the script on the engine version it specifies |
| `rknit-wasm-<version>.tgz` | `scripts/build_wasm.sh` | The Chrome extension, which installs it as the npm package `rknit-wasm` from this repository's release of that version |

Both scripts write to `dist/`, which git ignores, and accept `debug` for a faster build. The header of each script lists its requirements.

`scripts/release.sh` releases a version. It builds the npm package and creates the release `v<version>`, where the version is the workspace version, with the package attached. The release is tagged on the repository's current commit. The script then publishes the crates to crates.io from the repository at that tag.

The JavaScript binding's tests run in Node after `scripts/build_wasm.sh`: `node --test bindings/wasm/tests/`.

</details>

## License

Released under the [MIT License](LICENSE). Third-party licenses are listed in [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md).
