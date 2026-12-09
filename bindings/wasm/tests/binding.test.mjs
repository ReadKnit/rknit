// Tests the binding as JavaScript uses it, with the purpose-built test
// handbook (fixtures/handbook). A loader serves its pages the way a browser
// page would. Run `scripts/build_wasm.sh` first, then
// `node --test bindings/wasm/tests/`.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  initSync, Library, discoverToc, linksInHtml, errorCodeForHttpStatus, readPages, readPagesAgain, readMissingOf, pagesAgain,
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

/** Returns the file name a saved site stores a URL under, the same name that fixtures/test_sites.rs uses. */
const savedName = (url) => url.replace('://', '_').replace(/[.\-/]/g, '_');

/** Creates a failure as a loader reports it: an Error with its code. */
const failure = (reason, code) => Object.assign(new Error(reason), { code });

/** Returns a loader that serves the handbook's pages and images. A URL fails
 * with a transient error while `failing` contains it. */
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

/** Returns an observer that records what a fetch reports. */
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

test('a fetch through the page\'s loader is stored, and its observer follows every download', () => {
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

test('a document is fetched again from where its pages came from, and its observer hears how much is coming', () => {
  const library = Library.inMemory();
  const links = CHAPTERS.slice(0, 2).map((chapter) => ({ url: HANDBOOK + chapter }));
  // Created from one page, from links that were given. There are now two links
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

  // A document that does not record where its pages came from cannot be fetched again
  const unknown = library.fetch({ urls: links.slice(0, 1), details: { title: 'One' }, source: 'null' }, savedHandbook(), observer());
  assert.throws(() => library.refetch(unknown, savedHandbook(), observer()), /does not say where its pages came from/);
});

test('a loader is told the pages, then each page\'s images, before it is asked for them', () => {
  const told = [];
  const loader = { ...savedHandbook(), willDownload: (urls) => told.push(urls) };
  fetchHandbook(Library.inMemory(), loader);
  assert.deepEqual(told[0], CHAPTERS.map((chapter) => HANDBOOK + chapter));
  assert.ok(told.slice(1).flat().every((url) => url.startsWith(`${HANDBOOK}img/`)));
});

test('a stored document comes back as a plugin is handed it, its images as bytes, for a client to render', () => {
  const library = Library.inMemory();
  const { id } = fetchHandbook(library, savedHandbook());
  let handed = null;
  library.exportPlugin(id, {
    metadata: { id: 'handed', name: 'Handed', description: 'What a plugin is handed', version: '1.0.0' },
    render: (document, capabilities, output) => {
      handed = document;
      output.write('handed.txt', '');
    },
  }, {});
  const stored = library.document(id);
  assert.deepStrictEqual(stored, handed);
  assert.equal(stored.sections.length, CHAPTERS.length);
  assert.ok(stored.assets.length > 0 && stored.assets.every((asset) => asset.data instanceof Uint8Array));
});

test('what failed for a reason of the moment is kept missing, and read again in its place', () => {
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

test('a loader says a refusal by its HTTP status: a site that keeps refusing is asked for no more, the loader is told, and one for debugging goes on', () => {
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
  assert.match(follow.failures.at(-1).reason, /^https:\/\/handbook\.example refused 5 downloads in a row, and is asked for no more in this fetch/);

  const debugging = refusing({ robots: true, refusals: false }).loader;
  assert.equal(debugging.asked.length, CHAPTERS.length);
  assert.deepEqual(debugging.held, []);
});

test('a document keeps the sites that reserved its pages from AI uses when they were read', () => {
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
  // A site that declares nothing reserves nothing
  const open = Library.inMemory();
  fetchHandbook(open, savedHandbook());
  assert.deepEqual(open.documents()[0].reserved, []);
});

test('a read apart from the library is stored by it: a new document, one in its place, and what was missing', () => {
  // As in a browser: the read runs in one worker and the library in another,
  // and the document is passed from one to the other unchanged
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
  // The page that is gone has an empty placeholder, and is listed as missing with the reason
  assert.equal(summary.section_count, 3);
  assert.deepEqual(summary.missing.map((item) => [item.address, item.kind]).sort(), [[gone, 'page'], [image, 'image']]);
  assert.deepEqual(library.document(id).missing.map((item) => item.address).sort(), [gone, image].sort());

  failing.clear();
  const filled = readMissingOf(library.document(id), savedHandbook(failing), observer());
  // The image that arrived is passed as bytes, like the images of every read
  const bytes = (read) => read.assets.length > 0 && read.assets.every((asset) => asset.data instanceof Uint8Array);
  assert.ok(bytes(filled));
  assert.deepEqual(library.storeMissingRead(id, filled).map((item) => item.address), [gone]);

  const again = readPagesAgain(summary.source, savedHandbook(), observer());
  assert.ok(bytes(again));
  assert.equal(library.store(again, { replacing: id, source: summary.source }), id);
  assert.deepEqual(library.documents().map((book) => [book.id, book.section_count, book.missing.length]), [[id, 2, 0]]);

  // A read that fetched none of its pages stores nothing
  const nothing = readPages({ urls: [{ url: gone }] }, savedHandbook(), observer());
  assert.throws(() => library.store(nothing, { details: { title: 'Nothing' } }), /None of the pages could be read/);
});

test('a read offers the document as read so far, which the library stores as the book, then the whole read in its place', () => {
  const library = Library.inMemory();
  const urls = CHAPTERS.slice(0, 3).map((chapter) => ({ url: HANDBOOK + chapter }));
  const request = { urls, details: { title: 'So Far' }, source: '{}' };
  const taken = [];
  const document = readPages(request, savedHandbook(), {
    ...observer(),
    wantsReadSoFar: () => true,
    readSoFar: (soFar) => taken.push(soFar),
  });
  // One document as each page arrives: the pages not read yet are empty placeholders, listed as missing
  assert.deepEqual(taken.map((soFar) => soFar.missing.map((item) => item.address)), [
    [urls[1].url, urls[2].url], [urls[2].url], [],
  ]);
  assert.ok(taken.every((soFar) => soFar.sections.length === 3 && soFar.assets.length === 0));
  const id = library.store(taken[0], request);
  assert.deepEqual(library.documents().map((book) => [book.title, book.section_count, book.missing.length]), [['So Far', 3, 2]]);
  library.store(taken[1], { replacing: id, source: '{}' });
  assert.equal(library.store(document, { replacing: id, source: '{}' }), id);
  assert.deepEqual(library.documents().map((book) => [book.title, book.section_count, book.missing.length]), [['So Far', 3, 0]]);
  assert.ok(document.assets.length > 0 && document.assets.every((asset) => asset.data instanceof Uint8Array));
  assert.equal(library.document(id).assets.length, document.assets.length);
});

test('an observer that throws stops the fetch, which fails with what it threw, and the library goes on', () => {
  const library = Library.inMemory();
  const threw = new Error('The page that followed the fetch is gone');
  const throwing = (callback) => ({ ...observer(), [callback]: () => { throw threw; } });
  for (const callback of ['willDownloadPages', 'didDownload', 'willDownloadImages']) {
    assert.throws(() => fetchHandbook(library, savedHandbook(), throwing(callback)), (thrown) => thrown === threw);
  }
  const failing = new Set([HANDBOOK + CHAPTERS[0]]);
  assert.throws(() => fetchHandbook(library, savedHandbook(failing), throwing('didFail')), (thrown) => thrown === threw);
  assert.throws(() => readPages({ urls: [{ url: HANDBOOK + CHAPTERS[0] }] }, savedHandbook(), throwing('didDownload')), (thrown) => thrown === threw);
  // None of these reads stores anything, and the library accepts the next fetch
  assert.deepEqual(library.documents(), []);
  assert.equal(library.documents().length + 1, fetchHandbook(library, savedHandbook()).id);
});

test('the engine\'s errors are thrown as Errors with their code', () => {
  const library = Library.inMemory();
  assert.throws(() => library.outline(7), { message: 'The library has no document 7', code: 'unspecified' });
  assert.equal(errorCodeForHttpStatus(404), 'content_not_found');
  assert.equal(errorCodeForHttpStatus(503), 'transient');
  assert.equal(errorCodeForHttpStatus(403), 'unspecified');
});

test('the details the user changes are stored, and a deleted document is gone', () => {
  const library = Library.inMemory();
  const { id } = fetchHandbook(library, savedHandbook());
  library.updateDetails(id, { title: 'Tallies', author: 'The Handbook Team', publisher: '', description: '', lang_code: 'en' });
  assert.deepEqual(library.outline(id).details, {
    title: 'Tallies', author: 'The Handbook Team', publisher: '', description: '', lang_code: 'en',
  });
  library.deleteDocument(id);
  assert.deepEqual(library.documents(), []);
});

test('the library finds the chapters that say what is searched for, and where they say it', () => {
  const library = Library.inMemory();
  const { id } = fetchHandbook(library, savedHandbook());
  const [best] = library.search('borrow', 10);
  assert.equal(best.document_id, id);
  assert.equal(best.document_title, 'The Tally Handbook');
  assert.match(best.title, /Borrowing/);
  assert.ok(best.excerpt.some((part) => part.matched && /^borrow$/i.test(part.text)));
  assert.deepEqual(library.search('no such words anywhere', 10), []);
});

test('a contents page gives its chapters with their nesting, and picked links keep theirs', () => {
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

test('the pages a document would be fetched again from are found from its source, without reading them', () => {
  const url = `${HANDBOOK}toc.html`;
  const [toc] = discoverToc(savedHandbook().page(url), url, false, savedHandbook());
  const excluded = [HANDBOOK + CHAPTERS[1]];
  const asked = [];
  const loader = { ...savedHandbook(), page: (address) => { asked.push(address); return savedHandbook().page(address); } };
  const pages = pagesAgain(JSON.stringify({ address: url, excluded, toc: toc.source, toc_label: toc.label }), loader);
  const addresses = (urls) => urls.flatMap((entry) => [entry.url, ...addresses(entry.sub_urls)]);
  assert.deepEqual(addresses(pages), addresses(toc.urls).filter((address) => !excluded.includes(address)));
  assert.ok(asked.includes(url));
  assert.ok(!asked.some((address) => CHAPTERS.some((chapter) => address === HANDBOOK + chapter)), 'no page of the book is read');
});

/** Returns the files of the zip `bytes` as text, by path. */
function unzipped(bytes) {
  const file = join(mkdtempSync(join(tmpdir(), 'readknit-plugin-')), 'export.zip');
  writeFileSync(file, bytes);
  const names = execFileSync('unzip', ['-Z1', file], { encoding: 'utf8' }).split('\n').filter((name) => name && !name.endsWith('/'));
  return Object.fromEntries(names.map((name) => [name, execFileSync('unzip', ['-p', file, name], { encoding: 'utf8' })]));
}

/** Returns a plugin that writes the words it downloads to a single file, which it names. */
const wordsPlugin = (render = (document, capabilities, output) => {
  output.write('words.txt', capabilities.downloader('words').download());
}) => ({
  metadata: {
    id: 'words',
    name: 'Words',
    description: 'The words of a list',
    version: '1.0.0',
    approved_deps: [{ id: 'words', dependency: { asset_download: { asset_type: 'text', source: { url: 'https://example.com/words.txt' } } } }],
  },
  render,
});

test('a plugin is handed what the user approved as the client downloaded it, and a file it writes alone is the export, as it named it', () => {
  const library = Library.inMemory();
  const { id } = fetchHandbook(library, savedHandbook());
  const exported = library.exportPlugin(id, wordsPlugin(), { words: new TextEncoder().encode('one two') });
  assert.equal(exported.filename, 'words.txt');
  assert.equal(new TextDecoder().decode(exported.bytes), 'one two');

  // An asset that was not downloaded, or not approved, fails the export with the reason
  assert.throws(() => library.exportPlugin(id, wordsPlugin(), {}), { message: '"words" wasn\'t downloaded' });
  const greedy = wordsPlugin((document, capabilities) => capabilities.downloader('more'));
  assert.throws(() => library.exportPlugin(id, greedy, { words: new Uint8Array() }), { message: 'The plugin depends on no "more"' });

  // Files zipped into one file count as a single file of the export
  const zipping = wordsPlugin((document, capabilities, output) => {
    output.zip('words.zip', [['a.txt', 'one'], ['b/c.txt', capabilities.downloader('words').download()]]);
  });
  const zipped = library.exportPlugin(id, zipping, { words: new TextEncoder().encode('two') });
  assert.equal(zipped.filename, 'words.zip');
  assert.deepEqual(unzipped(zipped.bytes), { 'a.txt': 'one', 'b/c.txt': 'two' });

  // An export fails with the error its plugin throws. A plugin that renders
  // asynchronously is rejected
  assert.throws(() => library.exportPlugin(id, wordsPlugin(() => { throw new Error('no words'); }), {}), { message: 'no words' });
  assert.throws(() => library.exportPlugin(id, wordsPlugin(async () => {}), {}), {
    message: 'The plugin renders asynchronously; the engine waits for none',
  });
});

test('a plugin\'s metadata is checked as the contract has it, saying why it is refused', () => {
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
  assert.throws(() => checkPluginMetadata({ ...metadata, script: 'eval' }), /^Error: The plugin's metadata is not the contract's: unknown field `script`/);
});

/** Returns a plugin with `id` that writes `files`, each a `[path, text]` pair. */
const writing = (id, files) => ({
  metadata: { id, name: id, description: 'Files', version: '1.0.0' },
  render: (document, capabilities, output) => files.forEach(([path, text]) => output.write(path, text)),
});

test('the files a plugin writes are zipped in a folder named after the document, the zip after the plugin too; several plugins are one zip, each in the folder the client keeps its format in; a document a client holds is exported as the stored one', () => {
  const library = Library.inMemory();
  const { id } = fetchHandbook(library, savedHandbook());
  const notes = writing('notes', [['index.md', 'index'], ['pages/one.md', 'one']]);
  const exported = library.exportPlugin(id, notes, {});
  assert.equal(exported.filename, 'The Tally Handbook.notes.zip');
  assert.deepEqual(unzipped(exported.bytes), { 'The Tally Handbook/index.md': 'index', 'The Tally Handbook/pages/one.md': 'one' });

  // Together: one plugin's files in a folder named with its id, and another's single file under the name it gave it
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

  // A document held outside the library is exported the same way as a stored document
  const held = library.document(id);
  assert.deepEqual(exportPluginOf(held, notes, {}), exported);
  assert.deepEqual(exportPluginsOf(held, [{ plugin: notes, assets: {}, folder: 'pkb' }], false), library.exportPlugins(id, [{ plugin: notes, assets: {}, folder: 'pkb' }], false));
  assert.throws(() => library.exportPlugins(id, [{ plugin: notes, assets: {} }], false), {
    message: 'A plugin exported with others has the folder it is kept in',
  });
});
