# rknit-wasm

WebAssembly bindings for the ReadKnit engine (`wasm-bindgen`), published as the `rknit-wasm` npm package and used by [ReadKnit for Chrome](https://github.com/ReadKnit/chrome-extension).

## API

- **`Library`:** `Library.open(name)` persists a SQLite library in the browser's Origin Private File System (OPFS); `Library.inMemory()` creates a temporary in-memory library. Exposes `documents`, `outline`, `search`, `fetch`, `refetch`, `readMissing`, `store`, `document`, `storeMissingRead`, `exportPlugin`, `exportPlugins`, `updateDetails`, and `deleteDocument`.
- **Stateless reads and exports:** `readPages`, `readPagesAgain`, `readMissingOf`, `exportPluginOf`, and `exportPluginsOf` run reads or exports without opening a local `Library`.
- **Discovery and utilities:** `discoverToc`, `linksInHtml`, `pagesAgain`, `pagesUnasked`, `errorCodeForHttpStatus`, and `checkPluginMetadata`.
- **Host interfaces:** Clients provide a `PageLoader` (`page`, `file`, optional `willDownload`, `hold`, `courtesy`, and HTTP error `status`/`retryAfter`) and `FetchObserver` (`willDownloadPages`, `willDownloadImages`, `didDownload`, `didFail`, optional `wantsReadSoFar`, `readSoFar`). Throwing from progress callbacks aborts the fetch; errors in `wantsReadSoFar`/`readSoFar` are ignored.

`rknit-wasm` bundles no exporters; browser clients supply JavaScript export plugins implementing the contract in [plugins/README.md](https://github.com/ReadKnit/rknit/tree/main/plugins).

Every call except `Library.open` blocks synchronously and should run inside a dedicated web worker in a cross-origin isolated context (`SharedArrayBuffer`).

## Build and Test

Build with `scripts/build_wasm.sh` from the repository root (requires the `wasm32-unknown-unknown` target, matching `wasm-bindgen-cli`, `cargo-about` for release builds, and LLVM), then test in Node:

```bash
node --test bindings/wasm/tests/*.test.mjs
```
