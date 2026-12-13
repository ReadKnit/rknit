# rknit-ffi

UniFFI bindings exposing the ReadKnit engine to Swift (and other UniFFI target languages).

- **`Library`:** Wraps core library operations, `refetch`, and multi-format export using [rknit-plugins](../../plugins).
- **`discover_toc` and `links_in_html`:** Table-of-contents discovery and manual link selection.
- **Host callbacks:** Implement `PageLoader` (to load pages and assets with an app's session) and `FetchObserver` (for progress and failure notifications). Omitting `PageLoader` falls back to direct HTTP without cookies.

All FFI calls block synchronously; invoke them off the main thread.

## Build and Test

Run `scripts/build_xcframework.sh` from the workspace root to generate `ReadKnit.swift` and `ReadKnitFFI.xcframework` in `dist/` (consumed by [ReadKnit/swift](https://github.com/ReadKnit/swift)).

```bash
cargo test -p rknit-ffi
```
