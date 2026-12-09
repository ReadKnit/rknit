# ReadKnit: content ownership and responsibility

ReadKnit is software that runs on your computer: the engine and `rknit` in this repository, the [Chrome extension](https://github.com/ReadKnit/chrome-extension) and the [Mac app](https://github.com/ReadKnit/swiftui). It downloads the pages you request from the sites that host them, as your browser does, and saves them as books and files on your computer. ReadKnit's authors run no server. No page, book or export reaches them, and they cannot see or stop what anyone fetches.

This page explains what that means for people who use ReadKnit and for people who run a site it is used on. It is not legal advice, and the law differs from country to country.

## Your responsibilities

- **Pages remain the property of their owners.** ReadKnit grants no rights to a page it fetches. What you may do with your copy is determined by the law where you are and by what the page's owner permits, through a licence on the page or the site's terms. The [MIT licence](LICENSE) applies to ReadKnit's code only, not to anything it fetches.
- **Keeping a personal copy is different from sharing it.** Many countries allow a reader to keep a personal copy of content they are allowed to read. Very few allow the reader to share, publish or sell it without the owner's permission. An export is an ordinary file, and you are responsible for where it goes next.
- **The same applies to use with a model.** The JSONL and Embedding Chunks formats contain a book's text, split up for a model to read. Some sites reserve their pages from text and data mining and from AI training, in their `robots.txt`, their terms or the page itself. A fetch requests each site's `robots.txt` (for a `Content-Signal`) and its `tdmrep.json`, and records with the book whether they reserved its pages. The Chrome extension tells you about a reservation before it writes one of those formats. ReadKnit does not read a site's terms or any other statement of this kind. Check them before you put a site's pages into a model, an index, or a service that retains what it receives.
- **A site's terms are between you and the site.** Some terms forbid automated downloads, or copies of any kind, and the site may close an account that breaks them. ReadKnit does not read a site's terms. Read them where it matters to you.
- **In the browser, requests are made as you.** The extension always fetches with your cookies for the site. The Mac app fetches with the sign-ins you made in it, unless you set it to plain HTTP. A page you are allowed to read is therefore fetched as you see it. The site sees those requests as yours, and your account is responsible for them. Content that is shown only to your account, such as your name in a page or a private page, is included in the book, so check a book before you share it. `rknit` sends no cookies.
- **ReadKnit circumvents nothing.** ReadKnit reads what a site sends to your browser and nothing more. It does not bypass any paywall, sign-in, DRM, CAPTCHA or limit, and its authors do not accept any change that would. Do not use ReadKnit, or a modified copy of it, to get past one.
- **Be considerate of the site.** A book of three hundred pages is three hundred requests, plus the requests for their images. Fetch what you will read, and do not fetch it repeatedly.

## What ReadKnit does on a site

| | `rknit`, and a program built on the crates | The Chrome extension | The Mac app |
|---|---|---|---|
| Identifies itself as | `ReadKnit/<version>`, in its `User-Agent` | your browser | its web view (Safari's engine) |
| Cookies | none | your cookies for the site, always | the web view's cookies, from the sign-ins you made in it; none on plain HTTP |
| Concurrent downloads | 4, or the value of `--jobs` | 6, as a browser makes to one site, or the value of the New Book field | 4 |
| A download that fails temporarily | tried 3 times in total: the second try after half a second and the third after one second, or after the wait the site requests (`Retry-After`) when that is longer. It is not retried when the site requests a wait of more than a minute | the same | the same |
| A site that refuses (403, 429) | receives no more requests in that fetch after 5 consecutive downloads are refused | the same | the same |

ReadKnit fetches the pages a person chose, when they ask, and the images in those pages. For a book that is set to be watched, it also requests the one page that lists the book's pages again, on the interval the reader set, which is at least one hour. It does not follow links from page to page unless told to (`--follow-links`, which stays on the same site).

ReadKnit is not a crawler: the pages a person chose are fetched as they chose them. Requests for pages that no one chose individually obey the site's `robots.txt`, using the rules for `ReadKnit` or, if there are none, the rules for all programs. These requests are:

- the pages a sitemap offers as a table of contents;
- the pages followed from a chosen page's links;
- a watched book's check of the page that lists its pages.

## If you run a site

- Requests come from your reader's own computer and IP address, never from ReadKnit's authors. The authors have no copy of your pages and cannot remove a copy that a reader keeps.
- `rknit` identifies itself in its `User-Agent` (`ReadKnit/<version>`) and respects a refusal. A page answered with a 403 is left out of the book. A page answered with a 429 is left out after three tries. The reader is told why. The extension and the app make requests as the reader's browser does, with the reader's session, and cannot be distinguished from the reader reading the site.
- A page behind a sign-in is fetched only for a reader who is signed in and is allowed to read it.

## Complaints

- **About ReadKnit itself** (its code, something of yours in its repositories, or how it behaves on your site): open an issue at [ReadKnit/rknit](https://github.com/ReadKnit/rknit/issues). Send a copyright notice about something in a repository to GitHub, which hosts the repositories. [Its DMCA policy](https://docs.github.com/en/site-policy/content-removal-policies/dmca-takedown-policy) explains how.
- **About a copy someone made with it**: that is the responsibility of whoever made the copy or whoever published it. ReadKnit's authors do not know who that is.

## Names

ReadKnit names other products to describe what it reads and writes: Chrome, Mac, Safari, GitHub, Markdown, EPUB, Obsidian, Foam, Logseq, Roam Research, Bear and TextPack, Notion, Google Docs, Confluence, OpenAI, Voyage, BAAI, Nomic, Qwen, Hugging Face. Those names are trademarks of their owners. ReadKnit is not made, sponsored or endorsed by any of them. Mac and Safari are trademarks of Apple Inc., registered in the U.S. and other countries and regions; Chrome and Google Docs are trademarks of Google LLC; Notion is a trademark of Notion Labs, Inc.
