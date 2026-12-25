# rknit-wasm

WebAssembly bindings for the ReadKnit engine (`wasm-bindgen`), published as the `rknit-wasm` npm package and used by [ReadKnit for Chrome](https://github.com/ReadKnit/chrome-extension).

## API

- **`Library`:** `Library.open(name)` persists a SQLite library in the browser's Origin Private File System (OPFS); `Library.inMemory()` creates a temporary in-memory library. Exposes `documents`, `outline`, `section`, `asset`, `search`, `fetch`, `refetch`, `readMissing`, `store`, `document`, `storeMissingRead`, `exportPlugin`, `exportPlugins`, `updateDetails`, and `deleteDocument`.
- **Stateless reads and exports:** `readPages`, `readPagesAgain`, `readMissingOf`, `exportPluginOf`, and `exportPluginsOf` run reads or exports without opening a local `Library`.
- **Discovery and utilities:** `discoverToc`, `discoverPages`, `linksInHtml`, `pagesAgain`, `pagesUnasked`, `errorCodeForHttpStatus`, and `checkPluginMetadata`.
- **Host interfaces:** Clients provide a `PageLoader` (`page`, `file`, optional `willDownload`, `hold`, `courtesy`, and HTTP error `status`/`retryAfter`) and `FetchObserver` (`willDownloadPages`, `willDownloadImages`, `didDownload`, `didFail`, optional `wantsReadSoFar`, `readSoFar`). Throwing from progress callbacks aborts the fetch; errors in `wantsReadSoFar`/`readSoFar` are ignored.

`rknit-wasm` bundles no exporters; browser clients supply JavaScript export plugins implementing the contract in [plugins/README.md](https://github.com/ReadKnit/rknit/tree/main/plugins).

For on-demand reading, use `library.outline(id)` for navigation and `library.section(id, displayOrder)` for a single section. Display order starts at 1 and includes nested sections. Each returned section has an empty `sections` array. For a bundled image, `library.asset(id, path)` returns the asset with `Uint8Array` data or `null` if the path is absent.

For a retry across workers, pass the result of `library.document(id)` to `readMissingOf`, then pass the returned document to `library.storeMissingRead(id, document)`. Keep its opaque `revision` field intact. If another fetch or retry changed the content, start over with a fresh document. Metadata edits alone leave a retry valid.

Every call except `Library.open` blocks synchronously and should run inside a dedicated web worker in a cross-origin isolated context (`SharedArrayBuffer`).

`discoverPages` takes the same arguments as `discoverToc` and returns a single chapter tree with duplicate addresses removed. Save `toc: "merged"` to repeat that discovery with `pagesAgain` or `pagesUnasked`. Supply the selected discovered addresses in `toc_pages` to detect a scan that loses every selected chapter.

`PageLoader.page(url, chapter)` can return a string or `{ text, url }` with the final response URL after redirects. The second argument is true for chapter downloads and false for discovery.

## Build and Test

Run `scripts/build_wasm.sh` from the repository root. Install the `wasm32-unknown-unknown` target, LLVM and the `wasm-bindgen-cli` version matching `Cargo.lock`. Optimized builds also require `cargo-about` 0.8.4. Packaging requires npm.

All profiles write to `bindings/wasm/generated/` in this checkout.

| Profile | Output |
| --- | --- |
| `debug` | Debug WebAssembly module and JavaScript bindings |
| `browser` | Optimized module, bindings and third-party notices |
| `release` (default) | Same optimized files plus an npm archive in `dist/` |

Host-only Cargo checks skip the binding code. Check the WebAssembly target explicitly, then run the binding tests in Node after building. Put TypeScript 5.2 or newer (`tsc`) on your path to compile the worker test against the generated declarations. The release script runs the Node tests before publishing.

```bash
cargo check --locked -p rknit-wasm --target wasm32-unknown-unknown
node --test bindings/wasm/tests/*.test.mjs
```
