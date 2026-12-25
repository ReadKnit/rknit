# rknit-ffi

UniFFI bindings exposing the ReadKnit engine to Swift (and other UniFFI target languages).

- **`Library`:** Wraps core library operations, `refetch`, and multi-format export using [rknit-plugins](../../plugins).
- **`discover_toc` and `links_in_html`:** Table-of-contents discovery and manual link selection.
- **Host callbacks:** Implement `PageLoader` (to load pages and assets with an app's session) and `FetchObserver` (for progress and failure notifications). Omitting `PageLoader` falls back to direct HTTP without cookies.
  Return HTML with the final response URL from `page_response` so the engine can resolve relative links and images after redirects. Use the requested URL if it did not change. The `page` callback provides plain text for requests that only need the body. For HTTP failures, return `ReadKnitError::Http` with the status and optional raw `Retry-After` header. The engine handles both delay seconds and HTTP dates.

All FFI calls block synchronously; invoke them off the main thread.

## Build and Test

Run `scripts/build_xcframework.sh` from the workspace root to generate `ReadKnit.swift` and `ReadKnitFFI.xcframework` in `dist/`.

```bash
cargo test -p rknit-ffi
```
