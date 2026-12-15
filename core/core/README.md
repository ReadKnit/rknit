# rknit-core

SQLite library storage, full-text search, and export coordinator for the ReadKnit engine. `rknit-core` depends only on the traits in [rknit-api](https://github.com/ReadKnit/rknit/tree/main/core/api) and hardcodes no export formats; clients register whatever plugins they need (such as [rknit-plugins](https://github.com/ReadKnit/rknit/tree/main/plugins)). It also re-exports `ir`, `contract`, and `web`.

## Key APIs

- **`Library`:**
  - **Fetch and store:** `fetch`, `read_missing`, `store`, `store_missing_read`
  - **Read:** `documents`, `summary`, `outline`, `section`, `document`
  - **Search:** `search` (FTS5 trigram full-text search with ranked excerpts)
  - **Modify:** `update_details`, `delete_document`
  - **Shared path:** `Library::shared_path` uses `READKNIT_LIBRARY` when nonempty. macOS uses `$HOME/Library/Application Support/org.ahmed.ReadKnitApp/library.sqlite`. Linux keeps that file if present and otherwise uses `readknit/library.sqlite` under `$XDG_DATA_HOME` or `$HOME/.local/share`.
- **Export:** `export` (single plugin, auto-zipping multi-file outputs) and `export_together` (bundles multiple plugins into one `.zip` archive).

## License

Released under the [MIT License](LICENSE).
