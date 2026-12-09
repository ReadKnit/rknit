# rknit-core

The core of ReadKnit. It contains the library, a SQLite file that stores every document as IR, and the coordinator, which carries out the user's requests. It reaches a source through its trait and a renderer through the plugin contract ([rknit-api](https://github.com/ReadKnit/rknit/tree/main/core/api)). It names no export format: a client registers the plugins it exports with. ReadKnit's built-in Rust plugins are [rknit-plugins](https://github.com/ReadKnit/rknit/tree/main/plugins). The crate re-exports the IR, the contract and the web source.

`Library` stores the documents:

- **Fetch**: `fetch` reads a `Source` into a new document, or replaces an existing document. `read_missing` reads only the parts a document is missing. A client that reads in one place and keeps its library in another stores what it read with `store` and `store_missing_read`.
- **Read**: `documents`, `summary`, `outline`, `section`, `document`.
- **Search**: `search` finds the sections that contain every requested word, matching anywhere inside a word. Each result has an excerpt around its first match.
- **Change**: `update_details`, `delete_document`.

Two functions export documents. `export(&document, plugin, capabilities)` returns what a plugin writes for a document, as the single file that a client saves. `export_together` returns the output of several plugins as one zip. A file that a plugin writes outside its export is rejected.

`Library::shared_path` returns the library file that the user's clients share: the file named by `READKNIT_LIBRARY`, otherwise the Mac app's.

What a client supplies, and the sequence of calls, are described in [CONTEXT.md](https://github.com/ReadKnit/rknit/blob/main/CONTEXT.md), under *What a client does*.

## Tests

`cargo test -p rknit-core` tests storing, listing, changing and refetching documents. The tests that export every format are in [rknit-plugins](https://github.com/ReadKnit/rknit/tree/main/plugins).
