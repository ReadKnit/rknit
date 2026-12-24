import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { isMainThread, parentPort, Worker, workerData } from 'node:worker_threads';
import * as wasm from '../generated/rknit_wasm.js';

wasm.initSync({ module: readFileSync(new URL('../generated/rknit_wasm_bg.wasm', import.meta.url)) });
const html = readFileSync(new URL('../../../fixtures/redirected.html', import.meta.url), 'utf8');

if (!isMainThread) {
  const { recover } = await import(workerData.consumer);
  parentPort.postMessage(recover(wasm, workerData.document, html));
} else {
  test('a typed worker retries a structured clone without overwriting a concurrent replacement', async t => {
    const out = mkdtempSync(join(tmpdir(), 'rknit-consumer-'));
    t.after(() => rmSync(out, { recursive: true, force: true }));
    execFileSync('tsc', ['--strict', '--target', 'es2022', '--lib', 'esnext,dom', '--module', 'nodenext',
      '--outDir', out, fileURLToPath(new URL('consumer.mts', import.meta.url))], { stdio: 'inherit' });
    const library = wasm.Library.inMemory();
    t.after(() => library.free());
    const urls = ['one', 'two'].map(name => ({ url: 'https://site.example/' + name }));
    const document = wasm.readPages({ urls }, {
      page(url) {
        if (url.endsWith('robots.txt')) return '';
        if (url.endsWith('two')) throw new Error('offline');
        return html;
      },
      file() { throw new Error('offline'); },
    }, { didDownload() {}, didFail() { return true; }, willDownloadPages() {}, willDownloadImages() {} });
    const id = library.store(document, { details: { title: 'First' }, source: '{}' });
    const retry = async () => {
      const worker = new Worker(new URL(import.meta.url), { workerData: {
        document: library.document(id), consumer: pathToFileURL(join(out, 'consumer.mjs')).href,
      } });
      try {
        return (await once(worker, 'message'))[0];
      } finally {
        await worker.terminate();
      }
    };
    const pending = retry();
    library.store(document, { replacing: id, source: '{}' });
    const stale = await pending;
    assert.throws(() => library.storeMissingRead(id, stale), /book changed/);
    assert.ok(library.document(id).missing.length);
    assert.deepEqual(library.storeMissingRead(id, await retry()), []);
    assert.ok(library.document(id).assets[0].data instanceof Uint8Array);
  });
}
