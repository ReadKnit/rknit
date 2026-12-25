import type { Document, FetchObserver, PageLoader } from '../generated/rknit_wasm.js';

type Bindings = typeof import('../generated/rknit_wasm.js');

export function recover(wasm: Bindings, document: Document, html: string): Document {
  const loader: PageLoader = {
    page(url) { return { text: html, url }; },
    file() { return Uint8Array.of(137, 80, 78, 71, 13, 10, 26, 10); },
  };
  const observer: FetchObserver = {
    didDownload() {},
    didFail(_download, reason) { throw new Error(reason); },
    willDownloadPages() {},
    willDownloadImages() {},
  };
  const recovered = wasm.readMissingOf(document, loader, observer);
  if (!document.revision || recovered.revision !== document.revision) throw new Error('Lost retry revision');
  if (recovered.missing.length) throw new Error('Retry left items missing');
  if (!(recovered.assets[0]?.data instanceof Uint8Array)) throw new Error('Expected binary assets');
  return recovered;
}
