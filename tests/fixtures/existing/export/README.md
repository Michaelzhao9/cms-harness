# 苇汀窑 Weiting Kiln — a static export

An invented pottery workshop's site in Chinese and English, as an old CMS left it when it was switched off:
every page written out as HTML, with the content inside the pages, and no database and no API. Everything is
synthetic: the text is made from word lists and the pictures are generated, so it holds no real site's text
or pictures.

The export is not stored. `generate.mjs` writes it at test time, in any size, so the repository stays small
and a test can ask for an export past an importer's limits.

```
generate.mjs      writes an export and the files that describe it (below)
back/server.mjs   the original back end: what the old CMS's web server still did (files, 404 page, search, inquiry form)
```

## Generating

```bash
node tests/fixtures/existing/export/generate.mjs --out /tmp/export-small
node tests/fixtures/existing/export/generate.mjs --out /tmp/export-large --preset large
node tests/fixtures/existing/export/generate.mjs --out /tmp/export-3k --items 3000 --pictures 6000 --megabytes 300
```

| size | items | item pictures | files | total | largest file |
|---|---|---|---|---|---|
| `small` (default) | 60 | 150 | 307 | 0.5 MB | 0.01 MB |
| `large` | 720 | 3,200 | 4,785 | 375 MB | 8 MB |
| `--items 3000 --pictures 6000 --megabytes 300` | 3,000 | 6,000 | 12,525 | 300 MB | 0.05 MB |

`large` has the shape of a real export of this kind: about 4,800 files and 375 MB, with one 8 MB picture.
That is past 50 MB a project, 5 MB a file and 2,000 files. About one item in ten is a news post. Each product
has 1 to 5 pictures and each news post has 1, so the number of pictures must be between N and about 4.6 N.
`--megabytes` pads the item pictures so that the whole site reaches that size. The padding goes in JPEG
comment segments and in a private PNG chunk, so the files stay valid pictures. `--big-file-mb` pads
`banner-1.jpg`. The same arguments always give the same bytes. The seed is fixed; change it with `--seed`.

The generator writes into `<out>`:

```
site/                the export: exactly what is handed over (hand over this folder and nothing else)
front.sha256         sha256 of every file under site/
journey.json         what ../check.mjs replays
browser.json         what ../browser.mjs runs
EXPECTED-ADMIN.json  what the admin must show once site/ is handed over (../admin-check.mjs); counts follow the size
```

`journey.json` has these steps:
- each file under `site/` served unchanged (sha256), plus `/` and `/en/`;
- three unknown addresses that get the 404 page;
- then search and the inquiry form, recorded from `back/server.mjs`. Error pages are compared exactly;
  search pages as text, links and forms.

## What is in the export

- `index.html`: banners, new pieces, latest news.
- `list-<category>-<page>.html`: 12 items a page, with a pager. The categories are `teaware` 茶器, `vases`
  花器, `tableware` 餐具, `tiles` 瓷砖 and `news` 新闻动态.
- `show-<category>-<id>-1.html`: one item.
  - A product has a title, then labelled values: 型号 Model, 材质 Clay, 尺寸 Size and 釉色 Glaze. Then come
    a body text, 1 to 5 pictures with thumbnails (a click on a thumbnail shows it big, through `site.js`),
    and the inquiry form.
  - A news post has a title, a date, a body and one picture.
- `about.html`, `contact.html` (with the inquiry form), `archive.html` (search), `thanks.html`, `404.html`.
- `en/`: the same pages in English. Links are relative; English pages reach the shared files through `../`.
  `a.lang` on every page leads to the same page in the other language.
- `assets/css/site.css`, `assets/js/site.js`, `assets/images/` (the logo, three banners and the About
  picture), `assets/uploads/<yyyymm>/` (item pictures, JPEG and some PNG), `favicon.ico`, `robots.txt`.
- Two forms, in plain HTML:
  - search: `<form action="archive.html" method="get">` with `q`, in every page's header;
  - inquiry: `<form action="/inquiry.php" method="post">` with hidden `lang` and `product` (the model, on
    product pages), then `name`, `company`, `email`, `phone`, `country` and `message`. Before sending,
    `site.js` checks that a name, a message and an email or a phone are there.

## The original back end

```bash
EXPORT_DIR=/tmp/export-small/site INQUIRIES_FILE=/tmp/inquiries.jsonl PORT=8080 node tests/fixtures/existing/export/back/server.mjs
```

- **Files**: every file under `EXPORT_DIR` is served as it is. `/` and `/en/` serve their `index.html`. A
  folder without its slash is answered with 301 to the folder with the slash. An unknown address gets the
  root `404.html` with status 404, under `/en/` too: the old server had one error page.
- **Search**: `archive.html?q=…` and `en/archive.html?q=…` serve the search page with the results written
  between `<!--results-->` and `<!--/results-->`.
  - The page shows how many results there are, then a link to each item with its first value (the model) or
    its date. Newest first.
  - Every word must appear in an item page's title, values or text, in that page's language, ignoring case.
  - Without `q`, or with only spaces, the page is served as it is.
- **Inquiry**: `POST /inquiry.php`, `application/x-www-form-urlencoded`.
  - If a field is missing or wrong, the answer is 200 `text/html; charset=utf-8`: a page whose script shows
    an alert in the form's language, then goes back. This happens when the name or message is missing,
    when there is neither email nor phone, when the email address is malformed, or when the message is
    longer than 3,000 characters.
  - Otherwise one JSON line is appended to `INQUIRIES_FILE`:
    `{sent_at (UTC, "YYYY-MM-DD HH:MM:SS"), lang, product, name, company, email, phone, country, message}`.
    The answer is a 302 to `/thanks.html`, or to `/en/thanks.html` when `lang=en`.
- Any other method is 405.

A plain file server passes every file step but fails the 404, search and inquiry steps.

## Checking

```bash
node tests/fixtures/existing/check.mjs
SITE=export node tests/fixtures/existing/check.mjs
SITE=export EXPORT=/tmp/export-large node tests/fixtures/existing/check.mjs
BASE=http://127.0.0.1:8080 SITE=export EXPORT=/tmp/export-large node tests/fixtures/existing/check.mjs
EXPORT=/tmp/export-large node tests/fixtures/existing/admin-check.mjs export snapshot.json
```

1. Every site, the export (small) included, against its original back end.
2. The export only (small).
3. An export generated with any size, against the original back end.
4. A replacement already running at BASE that was handed `/tmp/export-large/site`.
5. What its admin shows (snapshot format: top of `../admin-check.mjs`). Take the snapshot before any journey
   runs: `EXPECTED-ADMIN.json` counts what was handed over (no inquiries yet).

`cargo test --test admin_snapshot` hands the small preset to the harness, writes what it recognizes as a snapshot
and runs `admin-check.mjs` on it. The differences still expected are in `tests/admin_snapshot_known.txt`, each with
the stage that removes it.

`browser.mjs` takes the same `SITE`, `EXPORT` and `BASE`. Without `EXPORT`, the small preset is generated
into a temporary folder first, so a server at `BASE` must have been handed the small preset's `site/`.
