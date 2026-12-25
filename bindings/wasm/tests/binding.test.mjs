import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  initSync, Library, discoverToc, discoverPages, pagesUnasked, linksInHtml, errorCodeForHttpStatus, readPages, readPagesAgain, readMissingOf, pagesAgain,
  checkPluginMetadata, exportPluginOf, exportPluginsOf,
} from '../generated/rknit_wasm.js';

initSync({ module: readFileSync(new URL('../generated/rknit_wasm_bg.wasm', import.meta.url)) });

const fixtures = new URL('../../../fixtures/', import.meta.url);
const HANDBOOK = 'https://handbook.example/book/';
const CHAPTERS = [
  'ch04-00-understanding-tallies.html',
  'ch04-01-what-is-a-tally.html',
  'ch04-02-counting-and-borrowing.html',
  'ch04-03-windows.html',
  'ch05-03-method-syntax.html',
  'ch08-02-labels.html',
  'ch10-03-lifetimes.html',
  'ch15-02-merging.html',
];

const savedName = (url) => url.replace('://', '_').replace(/[.\-/]/g, '_');

const failure = (reason, code) => Object.assign(new Error(reason), { code });

function savedHandbook(failing = new Set()) {
  const read = (url, name) => {
    if (failing.has(url)) {
      throw failure(`${url} timed out`, 'transient');
    }
    const file = new URL(`handbook/${name}`, fixtures);
    if (!existsSync(file)) {
      throw failure(`No saved file for ${url}`, 'content_not_found');
    }
    return readFileSync(file);
  };
  return {
    page: (url) => read(url, `${savedName(url)}.html`).toString('utf8'),
    file: (url) => new Uint8Array(read(url, savedName(url))),
  };
}

function observer() {
  return {
    downloads: [],
    failures: [],
    didDownload(download) { this.downloads.push(download); },
    didFail(download, reason) { this.failures.push({ ...download, reason }); return true; },
    willDownloadPages() {},
    willDownloadImages() {},
  };
}

function fetchHandbook(library, loader, follow = observer()) {
  const id = library.fetch({
    urls: CHAPTERS.map((chapter) => ({ url: HANDBOOK + chapter })),
    details: { title: 'The Tally Handbook', publisher: 'handbook.example' },
    source: '{"address":"https://handbook.example/book/"}',
  }, loader, follow);
  return { id, follow };
}

test('fetching through a page loader stores the document and reports every download', () => {
  const library = Library.inMemory();
  const { id, follow } = fetchHandbook(library, savedHandbook());

  const [summary] = library.documents();
  assert.equal(summary.id, id);
  assert.equal(summary.title, 'The Tally Handbook');
  assert.equal(summary.section_count, CHAPTERS.length);
  assert.equal(summary.source, '{"address":"https://handbook.example/book/"}');
  assert.deepEqual(summary.missing, []);

  const outline = library.outline(id);
  assert.deepEqual(outline.sections.map((section) => section.source_url), CHAPTERS.map((c) => HANDBOOK + c));
  const pages = follow.downloads.filter((download) => download.media_type === 'text/html');
  assert.equal(pages.length, CHAPTERS.length);
  const images = follow.downloads.filter((download) => download.media_type !== 'text/html');
  assert.ok(images.length > 0 && images.every((image) => image.url.startsWith(`${HANDBOOK}img/`)));
  assert.deepEqual(follow.failures, []);
});

test('individual section and asset reads match the stored rows', () => {
  const library = Library.inMemory();
  const { id } = fetchHandbook(library, savedHandbook());
  const { sections, assets } = library.document(id);
  const section = library.section(id, 2);
  assert.deepEqual(section, { ...sections[1], sections: [] });
  for (const order of [0, 1.5, NaN, 2 ** 32]) {
    assert.throws(() => library.section(id, order), /Invalid section number/);
  }
  for (const order of [sections.length + 1, 65_537, 2 ** 32 - 1]) {
    assert.throws(() => library.section(id, order), new RegExp(`has no section ${order}$`));
  }
  assert.ok(assets.length);
  const asset = library.asset(id, assets[0].path);
  assert.ok(asset.data instanceof Uint8Array);
  assert.deepEqual(asset, assets[0]);
  assert.equal(library.asset(id, 'absent.png'), null);
  library.free();
});

test('refetch re-downloads pages from the stored origin and reports page count to the observer', () => {
  const library = Library.inMemory();
  const links = CHAPTERS.slice(0, 2).map((chapter) => ({ url: HANDBOOK + chapter }));
  const origin = JSON.stringify({
    address: links[0].url, excluded: [], follow_internal_links: false, links, toc: 'links', toc_label: 'Links',
  });
  const id = library.fetch({ urls: links.slice(0, 1), details: { title: 'Two Chapters' }, source: origin }, savedHandbook(), observer());
  assert.equal(library.documents()[0].section_count, 1);

  const told = [];
  const follow = { ...observer(), willDownloadPages: (count) => told.push(count) };
  assert.equal(library.refetch(id, savedHandbook(), follow), id);
  const [summary] = library.documents();
  assert.equal(summary.section_count, 2);
  assert.equal(summary.title, 'Two Chapters');
  assert.deepEqual(told, [2]);

  const unknown = library.fetch({ urls: links.slice(0, 1), details: { title: 'One' }, source: 'null' }, savedHandbook(), observer());
  assert.throws(() => library.refetch(unknown, savedHandbook(), observer()), /does not say where its pages came from/);
});

test('willDownload announces pages, then images, before requesting them', () => {
  const told = [];
  const loader = { ...savedHandbook(), willDownload: (urls) => told.push(urls) };
  fetchHandbook(Library.inMemory(), loader);
  assert.deepEqual(told[0], CHAPTERS.map((chapter) => HANDBOOK + chapter));
  assert.ok(told.slice(1).flat().every((url) => url.startsWith(`${HANDBOOK}img/`)));
});

test('library.document returns the full document and image bytes matching plugin input', () => {
  const library = Library.inMemory();
  const { id } = fetchHandbook(library, savedHandbook());
  let handed = null;
  library.exportPlugin(id, {
    metadata: { id: 'handed', name: 'Handed', description: 'Captures the document passed to render', version: '1.0.0' },
    render: (document, capabilities, output) => {
      handed = document;
      output.write('handed.txt', '');
    },
  }, {});
  const { revision, ...stored } = library.document(id);
  assert.ok(revision);
  assert.deepStrictEqual(stored, handed);
  assert.equal(stored.sections.length, CHAPTERS.length);
  assert.ok(stored.assets.length > 0 && stored.assets.every((asset) => asset.data instanceof Uint8Array));
});

test('transient download failures are recorded as missing and filled in place on retry', () => {
  const library = Library.inMemory();
  const image = `${HANDBOOK}img/tally04-01.svg`;
  const failing = new Set([image]);
  const { id, follow } = fetchHandbook(library, savedHandbook(failing));
  assert.deepEqual(follow.failures.map((failed) => [failed.url, failed.reason]), [[image, `${image} timed out`]]);
  const [summary] = library.documents();
  assert.deepEqual(summary.missing, [{ address: image, kind: 'image', reason: `${image} timed out` }]);

  failing.clear();
  const again = observer();
  assert.deepEqual(library.readMissing(id, savedHandbook(failing), again), []);
  assert.deepEqual(again.downloads.map((download) => download.url), [image]);
  assert.deepEqual(library.documents()[0].missing, []);
});

test('repeated HTTP refusals trigger hold unless courtesy.refusals is disabled', () => {
  const refusing = (courtesy) => {
    const saved = savedHandbook();
    const loader = {
      asked: [],
      held: [],
      courtesy,
      page(url) {
        if (!url.includes('/book/ch')) {
          return saved.page(url);
        }
        this.asked.push(url);
        throw Object.assign(new Error(`HTTP error with code 403 for ${url}`), { status: 403 });
      },
      file: (url) => saved.file(url),
      hold(site, seconds) { this.held.push([site, seconds]); },
    };
    const follow = observer();
    assert.throws(() => fetchHandbook(Library.inMemory(), loader, follow), /None of the pages could be read/);
    return { loader, follow };
  };
  const { loader, follow } = refusing(undefined);
  assert.equal(loader.asked.length, 5);
  assert.deepEqual(loader.held, [['https://handbook.example', undefined]]);
  assert.match(follow.failures.at(-1).reason, /^https:\/\/handbook\.example refused 5 downloads in a row, so no more downloads will be requested from it in this fetch/);

  const debugging = refusing({ robots: true, refusals: false }).loader;
  assert.equal(debugging.asked.length, CHAPTERS.length);
  assert.deepEqual(debugging.held, []);
});

test('documents record sites that declared AI reservations during fetch', () => {
  const saved = savedHandbook();
  const loader = {
    ...saved,
    page: (url) => (url === 'https://handbook.example/robots.txt' ? 'User-agent: *\nContent-Signal: ai-train=no\n' : saved.page(url)),
  };
  const library = Library.inMemory();
  const { id } = fetchHandbook(library, loader);
  const reserved = [{ site: 'handbook.example', file: 'robots.txt' }];
  assert.deepEqual(library.documents()[0].reserved, reserved);
  assert.deepEqual(library.document(id).reserved, reserved);
  const snapshots = [];
  readPages({ urls: [{ url: HANDBOOK + CHAPTERS[0] }] }, loader, {
    ...observer(), wantsReadSoFar: () => true, readSoFar: (book) => snapshots.push(book),
  });
  assert.deepEqual(snapshots[0].reserved, reserved);
  const open = Library.inMemory();
  fetchHandbook(open, savedHandbook());
  assert.deepEqual(open.documents()[0].reserved, []);
});

test('standalone reads can be stored as new documents, replacements, or missing-item retries', () => {
  const library = Library.inMemory();
  const image = `${HANDBOOK}img/tally04-01.svg`;
  const gone = `${HANDBOOK}gone.html`;
  const failing = new Set([image]);
  const request = {
    urls: [...CHAPTERS.slice(0, 2), 'gone.html'].map((chapter) => ({ url: HANDBOOK + chapter })),
    details: { title: 'Read Apart' },
    source: JSON.stringify({ address: HANDBOOK + CHAPTERS[0], links: CHAPTERS.slice(0, 2).map((c) => ({ url: HANDBOOK + c })), toc: 'links' }),
  };
  const document = readPages(request, savedHandbook(failing), observer());
  const id = library.store(document, request);
  const [summary] = library.documents();
  assert.equal(summary.title, 'Read Apart');
  assert.equal(summary.section_count, 3);
  assert.deepEqual(summary.missing.map((item) => [item.address, item.kind]).sort(), [[gone, 'page'], [image, 'image']]);
  assert.deepEqual(library.document(id).missing.map((item) => item.address).sort(), [gone, image].sort());

  failing.clear();
  const filled = readMissingOf(library.document(id), savedHandbook(failing), observer());
  const bytes = (read) => read.assets.length > 0 && read.assets.every((asset) => asset.data instanceof Uint8Array);
  assert.ok(bytes(filled));
  assert.deepEqual(library.storeMissingRead(id, filled).map((item) => item.address), [gone]);

  const again = readPagesAgain(summary.source, savedHandbook(), observer());
  assert.ok(bytes(again));
  assert.equal(library.store(again, { replacing: id, source: summary.source }), id);
  assert.deepEqual(library.documents().map((book) => [book.id, book.section_count, book.missing.length]), [[id, 2, 0]]);

  const nothing = readPages({ urls: [{ url: gone }] }, savedHandbook(), observer());
  assert.throws(() => library.store(nothing, { details: { title: 'Nothing' } }), /None of the pages could be read/);
});

test('redirected chapter images use the final URL while refetch keeps the saved address', () => {
  const saved = savedHandbook();
  const address = 'https://handbook.example/old';
  const final = HANDBOOK + CHAPTERS[1];
  const fetched = [];
  const loader = {
    page(url, chapter) {
      if (!chapter) return saved.page(url);
      assert.equal(url, address);
      return { text: saved.page(final), url: final };
    },
    file(url) {
      fetched.push(url);
      return saved.file(url);
    },
  };
  const source = JSON.stringify({ address, toc: 'links', links: [{ url: address }] });
  const document = readPagesAgain(source, loader, observer());
  assert.equal(document.sections[0].attribution.source, address);
  assert.ok(fetched.includes(HANDBOOK + 'img/tally04-01.svg'));
  assert.deepEqual(document.missing, []);
});

test('incremental readSoFar snapshots can be stored and later replaced by the completed read', () => {
  const library = Library.inMemory();
  const urls = CHAPTERS.slice(0, 3).map((chapter) => ({ url: HANDBOOK + chapter }));
  const request = { urls, details: { title: 'So Far' }, source: '{}' };
  const taken = [];
  const document = readPages(request, savedHandbook(), {
    ...observer(),
    wantsReadSoFar: () => true,
    readSoFar: (soFar) => taken.push(soFar),
  });
  assert.deepEqual(taken.map((soFar) => soFar.missing.filter(({ kind }) => kind === 'page').map((item) => item.address)), [
    [urls[1].url, urls[2].url], [urls[2].url], [],
  ]);
  assert.ok(taken.every((soFar) => soFar.sections.length === 3 && soFar.assets.length === 0));
  const id = library.store(taken[0], request);
  assert.deepEqual(library.documents().map((book) => [book.title, book.section_count, book.missing.length]), [['So Far', 3, taken[0].missing.length]]);
  assert.ok(taken.at(-1).missing.some(({ kind }) => kind === 'image'));
  const recovered = readMissingOf(library.document(id), savedHandbook(), observer());
  assert.deepEqual(recovered.missing, []);
  assert.deepEqual(recovered.assets.map(a => a.path).sort(), document.assets.map(a => a.path).sort());
  library.store(taken[1], { replacing: id, source: '{}' });
  assert.throws(() => library.storeMissingRead(id, recovered), /book changed/);
  assert.equal(library.store(document, { replacing: id, source: '{}' }), id);
  assert.deepEqual(library.documents().map((book) => [book.title, book.section_count, book.missing.length]), [['So Far', 3, 0]]);
  assert.ok(document.assets.length > 0 && document.assets.every((asset) => asset.data instanceof Uint8Array));
  assert.equal(library.document(id).assets.length, document.assets.length);
});

test('an observer error aborts the fetch, rethrows the original error, and leaves the library usable', () => {
  const library = Library.inMemory();
  const threw = new Error('The page following the fetch was closed');
  const throwing = (callback) => ({ ...observer(), [callback]: () => { throw threw; } });
  for (const callback of ['willDownloadPages', 'didDownload', 'willDownloadImages']) {
    assert.throws(() => fetchHandbook(library, savedHandbook(), throwing(callback)), (thrown) => thrown === threw);
  }
  const failing = new Set([HANDBOOK + CHAPTERS[0]]);
  assert.throws(() => fetchHandbook(library, savedHandbook(failing), throwing('didFail')), (thrown) => thrown === threw);
  assert.throws(() => readPages({ urls: [{ url: HANDBOOK + CHAPTERS[0] }] }, savedHandbook(), throwing('didDownload')), (thrown) => thrown === threw);
  assert.deepEqual(library.documents(), []);
  assert.equal(library.documents().length + 1, fetchHandbook(library, savedHandbook()).id);
});

test('engine errors are thrown as Error instances with a code property', () => {
  const library = Library.inMemory();
  assert.throws(() => library.outline(7), { message: 'The library has no document 7', code: 'unspecified' });
  assert.equal(errorCodeForHttpStatus(404), 'content_not_found');
  assert.equal(errorCodeForHttpStatus(503), 'transient');
  assert.equal(errorCodeForHttpStatus(403), 'unspecified');
});

test('updateDetails persists metadata changes and deleteDocument removes the document', () => {
  const library = Library.inMemory();
  const { id } = fetchHandbook(library, savedHandbook());
  library.updateDetails(id, { title: 'Tallies', author: 'The Handbook Team', publisher: '', description: '', lang_code: 'en' });
  assert.deepEqual(library.outline(id).details, {
    title: 'Tallies', author: 'The Handbook Team', publisher: '', description: '', lang_code: 'en',
  });
  library.deleteDocument(id);
  assert.deepEqual(library.documents(), []);
});

test('search returns matching sections with highlighted excerpts', () => {
  const library = Library.inMemory();
  const { id } = fetchHandbook(library, savedHandbook());
  const [best] = library.search('borrow', 10);
  assert.equal(best.document_id, id);
  assert.equal(best.document_title, 'The Tally Handbook');
  assert.match(best.title, /Borrowing/);
  assert.ok(best.excerpt.some((part) => part.matched && /^borrow$/i.test(part.text)));
  assert.deepEqual(library.search('no such words anywhere', 10), []);
});

test('discoverToc and linksInHtml preserve nested chapter structure', () => {
  const url = `${HANDBOOK}toc.html`;
  const html = savedHandbook().page(url);
  const [toc, ...others] = discoverToc(html, url, false, savedHandbook());
  assert.deepEqual(others, []);
  assert.equal(toc.source, 'navigation');
  const chapter4 = toc.urls.find((entry) => entry.url === `${HANDBOOK}ch04-00-understanding-tallies.html`);
  assert.equal(chapter4.title, '4. Understanding Tallies');
  assert.equal(chapter4.sub_urls[0].title, '4.1. What Is a Tally?');

  const picked = linksInHtml(html, url);
  assert.ok(picked.some((entry) => entry.sub_urls.length > 0));
});

test('merged discovery, refetch and watching recover collapsed documentation chapters', () => {
  const root = 'https://site.test/docs/';
  const address = root + 'basics/chat';
  const html = `<link rel="alternate" type="text/markdown" href="chat.md">
    <a href="/docs/llms.txt">Index</a>
    <aside class="animate-footer-counter-space"><a href="chat">Chat</a>
    <a href="intro">Intro</a><a href="end">End</a></aside>
    <footer><a href="intro">Intro</a><a href="end">End</a><a href="/extra">Extra</a></footer>`;
  const files = new Map([
    [address, html],
    [root + 'llms.txt', `  - [Install](${root}start/install.md): setup`],
    [root + 'sitemap-pages.xml', `<urlset>
      <url><loc>${root}basics/intro</loc></url><url><loc>${root}start/install</loc></url>
      <url><loc>${address}</loc></url><url><loc>https://site.test/other</loc></url>
      <url><loc>https://other.test/docs/unrelated</loc></url></urlset>`],
  ]);
  const loader = { page: (url) => files.get(url) ?? '' };
  const local = discoverToc(html, address, false, loader);
  assert.deepEqual(local.map((list) => list.label).sort(), ['Footer links', 'Sidebar']);
  const pages = discoverPages(html, address, true, loader);
  assert.deepEqual(pages.map((page) => page.url), [
    root + 'basics/intro', root + 'start/install', address, root + 'basics/end', 'https://site.test/extra',
  ]);
  assert.equal(pages[1].title, 'Install');
  assert.equal(pages[2].title, 'Chat');
  const source = JSON.stringify({ address, toc: 'merged', toc_pages: [pages[1].url], includes_address: true, excluded: [pages[4].url] });
  assert.deepEqual(pagesAgain(source, loader), pages.slice(0, 4));
  assert.deepEqual(pagesUnasked(source, loader), pages.slice(0, 4));
  const arranged = [{ ...pages[1], url: pages[1].url + '#part' }];
  const reordered = pagesAgain(JSON.stringify({ ...JSON.parse(source), arranged }), loader);
  assert.deepEqual(reordered, [...arranged, pages[0], pages[2], pages[3]]);
  files.delete(root + 'sitemap-pages.xml');
  assert.throws(() => pagesAgain(source, loader), /none of the saved chapters/);
});

test('only site discovery follows a chapter’s HTML sidebar fallback', () => {
  const chapter = HANDBOOK + CHAPTERS[1];
  const contents = HANDBOOK + 'toc.html';
  const saved = savedHandbook();
  const html = saved.page(chapter);
  const asked = [];
  const loader = { ...saved, page: (url) => { asked.push(url); return saved.page(url); } };
  assert.deepEqual(discoverToc(html, chapter, false, loader), []);
  assert.deepEqual(asked, []);
  const fromChapter = discoverToc(html, chapter, true, loader);
  assert.deepEqual(fromChapter, discoverToc(saved.page(contents), contents, false, loader));
  assert.deepEqual(asked.filter((url) => url.startsWith(HANDBOOK)), [contents]);
});

test('a long Retry-After during discovery stops later requests to the same origin', () => {
  const asked = [];
  const held = [];
  const loader = {
    page(url) {
      asked.push(url);
      throw Object.assign(new Error('slow down'), { status: 429, retryAfter: 120 });
    },
    hold(site, seconds) { held.push([site, seconds]); },
  };
  discoverToc('<link rel="contents" href="/toc.html">', HANDBOOK, true, loader);
  assert.deepEqual(asked, ['https://handbook.example/robots.txt']);
  assert.deepEqual(held, [['https://handbook.example', undefined]]);
});

test('an oversized or non-finite Retry-After does not abort WebAssembly', () => {
  for (const retryAfter of [1e20, Infinity]) {
    const asked = [];
    const loader = {
      page(url) {
        asked.push(url);
        throw Object.assign(new Error('slow down'), { status: 429, retryAfter });
      },
    };
    discoverToc('<link rel="contents" href="/toc.html">', HANDBOOK, true, loader);
    assert.ok(asked.length >= 1);
  }
});

test('pagesAgain resolves refetch URLs from a stored origin without downloading chapters', () => {
  const url = `${HANDBOOK}toc.html`;
  const [toc] = discoverToc(savedHandbook().page(url), url, false, savedHandbook());
  const excluded = [HANDBOOK + CHAPTERS[1]];
  const asked = [];
  const loader = { ...savedHandbook(), page: (address) => { asked.push(address); return savedHandbook().page(address); } };
  const pages = pagesAgain(JSON.stringify({ address: url, excluded, toc: toc.source, toc_label: toc.label }), loader);
  const addresses = (urls) => urls.flatMap((entry) => [entry.url, ...addresses(entry.sub_urls)]);
  assert.deepEqual(addresses(pages), addresses(toc.urls).filter((address) => !excluded.includes(address)));
  assert.ok(asked.includes(url));
  assert.ok(!asked.some((address) => CHAPTERS.some((chapter) => address === HANDBOOK + chapter)), 'should not download chapter pages');
});

function unzipped(bytes) {
  const file = join(mkdtempSync(join(tmpdir(), 'readknit-plugin-')), 'export.zip');
  writeFileSync(file, bytes);
  const names = execFileSync('unzip', ['-Z1', file], { encoding: 'utf8' }).split('\n').filter((name) => name && !name.endsWith('/'));
  return Object.fromEntries(names.map((name) => [name, execFileSync('unzip', ['-p', file, name], { encoding: 'utf8' })]));
}

const wordsPlugin = (render = (document, capabilities, output) => {
  output.write('words.txt', capabilities.downloader('words').download());
}) => ({
  metadata: {
    id: 'words',
    name: 'Words',
    description: 'Writes a downloaded word list',
    version: '1.0.0',
    approved_deps: [{ id: 'words', dependency: { asset_download: { asset_type: 'text', source: { url: 'https://example.com/words.txt' } } } }],
  },
  render,
});

test('plugins receive approved assets and single-file or zipped outputs keep their filenames', () => {
  const library = Library.inMemory();
  const { id } = fetchHandbook(library, savedHandbook());
  const exported = library.exportPlugin(id, wordsPlugin(), { words: new TextEncoder().encode('one two') });
  assert.equal(exported.filename, 'words.txt');
  assert.equal(new TextDecoder().decode(exported.bytes), 'one two');

  assert.throws(() => library.exportPlugin(id, wordsPlugin(), {}), { message: '"words" wasn\'t downloaded' });
  const greedy = wordsPlugin((document, capabilities) => capabilities.downloader('more'));
  assert.throws(() => library.exportPlugin(id, greedy, { words: new Uint8Array() }), { message: 'The plugin depends on no "more"' });

  const zipping = wordsPlugin((document, capabilities, output) => {
    output.zip('words.zip', [['a.txt', 'one'], ['b/c.txt', capabilities.downloader('words').download()]]);
  });
  const zipped = library.exportPlugin(id, zipping, { words: new TextEncoder().encode('two') });
  assert.equal(zipped.filename, 'words.zip');
  assert.deepEqual(unzipped(zipped.bytes), { 'a.txt': 'one', 'b/c.txt': 'two' });

  assert.throws(() => library.exportPlugin(id, wordsPlugin(() => { throw new Error('no words'); }), {}), { message: 'no words' });
  assert.throws(() => library.exportPlugin(id, wordsPlugin(async () => {}), {}), {
    message: 'The plugin renders asynchronously, which the engine does not support',
  });
});

test('checkPluginMetadata validates metadata against the contract and reports violations', () => {
  const { metadata } = wordsPlugin();
  assert.deepEqual(checkPluginMetadata(metadata), { ...metadata, icon: null });
  assert.throws(() => checkPluginMetadata({ ...metadata, id: 'Words' }), {
    message: 'The plugin\'s metadata names its id "Words", which isn\'t lowercase letters, digits and -, starting with a letter',
  });
  const http = structuredClone(metadata);
  http.approved_deps[0].dependency.asset_download.source = { url: 'http://example.com/words.txt' };
  assert.throws(() => checkPluginMetadata(http), {
    message: 'The plugin\'s metadata downloads "http://example.com/words.txt" for "words", which is no https address',
  });
  assert.throws(() => checkPluginMetadata({ ...metadata, script: 'eval' }), /^Error: The plugin's metadata does not match the contract: unknown field `script`/);
});

const writing = (id, files) => ({
  metadata: { id, name: id, description: 'Files', version: '1.0.0' },
  render: (document, capabilities, output) => files.forEach(([path, text]) => output.write(path, text)),
});

test('multi-file plugins, combined plugin zips, and held documents are exported in the expected archive layout', () => {
  const library = Library.inMemory();
  const { id } = fetchHandbook(library, savedHandbook());
  const notes = writing('notes', [['index.md', 'index'], ['pages/one.md', 'one']]);
  const exported = library.exportPlugin(id, notes, {});
  assert.equal(exported.filename, 'The Tally Handbook.notes.zip');
  assert.deepEqual(unzipped(exported.bytes), { 'The Tally Handbook/index.md': 'index', 'The Tally Handbook/pages/one.md': 'one' });

  const together = (every) => library.exportPlugins(id, [
    { plugin: notes, assets: {}, folder: 'pkb' },
    { plugin: writing('one', [['The Tally Handbook.txt', 'all of it']]), assets: {}, folder: 'reading' },
    { plugin: wordsPlugin(), assets: { words: new TextEncoder().encode('one two') }, folder: 'plugins' },
  ], every);
  assert.equal(together(false).filename, 'The Tally Handbook-export.zip');
  assert.deepEqual(unzipped(together(false).bytes), {
    'pkb/notes/index.md': 'index',
    'pkb/notes/pages/one.md': 'one',
    'reading/The Tally Handbook.txt': 'all of it',
    'plugins/words.txt': 'one two',
  });
  assert.equal(together(true).filename, 'The Tally Handbook-all-formats.zip');

  const held = library.document(id);
  assert.deepEqual(exportPluginOf(held, notes, {}), exported);
  assert.deepEqual(exportPluginsOf(held, [{ plugin: notes, assets: {}, folder: 'pkb' }], false), library.exportPlugins(id, [{ plugin: notes, assets: {}, folder: 'pkb' }], false));
  assert.throws(() => library.exportPlugins(id, [{ plugin: notes, assets: {} }], false), {
    message: 'Each plugin exported with others must specify a `folder` string',
  });
});

test('a redirected page uses the final address for links and assets and keeps the original source', () => {
  const address = 'https://site.example/old';
  const files = [];
  const loader = {
    page: url => url.endsWith('/robots.txt') ? '' : ({ text: readFileSync(new URL('redirected.html', fixtures), 'utf8'), url: 'https://site.example/guide/index.html' }),
    file(url) {
      files.push(url);
      return Uint8Array.of(137, 80, 78, 71, 13, 10, 26, 10);
    },
  };
  const doc = readPages({ urls: [{ url: address }] }, loader, observer());
  assert.equal(doc.sections[0].attribution.source, address);
  assert.ok(doc.sections[0].blocks.some(block => block.content?.some(inline => inline.href === 'https://site.example/guide/notes.html')));
  assert.ok(files.includes('https://site.example/guide/images/bird.png'));
  assert.equal(doc.assets.length, 1);
});
