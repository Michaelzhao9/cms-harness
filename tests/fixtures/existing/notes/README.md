# Kelpwick Notes — boatyard crew handbook

An invented boatyard's crew handbook. It is a plain multi-page static site, hand-written HTML, CSS and one
script, with no build step. nginx serves it and proxies `/api/` and `/internal/` to a small JSON API. Crew
members edit notes with an API key. Open pages update themselves when a note changes. The club's main
website shows the latest notes through a widget on another origin.

`back/server.mjs` plays both parts in one Node 22 process, with no packages: the nginx rules listed below,
and the API.

```
front/            index.html, note.html, edit.html, search.html, about.html, 404.html, robots.txt, favicon.svg, css/site.css, js/notes.js, js/embed.js
front.sha256      sha256 of every file in front/
back/server.mjs   the API, the nightly job, and the nginx behaviour (static files, rewrite, redirects, 404 page)
back/redirects.map  the redirect table for old addresses, in nginx `map` syntax (nginx included this file)
db/               schema.sql + seed.sql (SQLite with an FTS5 index), postgres.sql, mysql.sql (same tables and rows)
record.mjs        drives the original back end and writes journey.json
journey.json      the recorded HTTP journey (replayed by ../check.mjs)
browser.json      the same journey as browser steps (run by ../browser.mjs)
EXPECTED-ADMIN.json  what the admin must show once the site is handed over: lists, pictures, forms (checked by ../admin-check.mjs)
```

## Running it

```bash
sqlite3 /tmp/notes.db < db/schema.sql && sqlite3 /tmp/notes.db < db/seed.sql
NOTES_DB=/tmp/notes.db GENERATED_DIR=/tmp/notes-public CRON_TOKEN=change-me CORS_ORIGINS=https://kelpwick.example node back/server.mjs
```

| Variable | Meaning | Default |
|---|---|---|
| `PORT` | port to listen on | `8080` |
| `NOTES_DB` | SQLite database file | `../var/notes.db` |
| `STATIC_ROOT` | the static site (nginx `root`) | `../front` |
| `GENERATED_DIR` | where the nightly job writes `sitemap.xml` and `feed.xml`, served at `/sitemap.xml` and `/feed.xml` | `../var/public` |
| `SITE_URL` | public address, used in the sitemap and feed | `https://notes.kelpwick.example` |
| `CORS_ORIGINS` | comma-separated origins allowed to call the API from a browser | none |
| `CRON_TOKEN` | the bearer token the scheduler sends to the nightly job. Without it, the job refuses every call | none |

The journey runs it with these values:
- `SITE_URL=https://notes.kelpwick.example`
- `CORS_ORIGINS=https://kelpwick.example,https://www.kelpwick.example`
- `CRON_TOKEN=test-only-cron-token-51e0b7a2c9d4`

## What nginx did

```nginx
map $uri $new_uri { default ""; include /etc/nginx/kelpwick/redirects.map; }
server {
    root /srv/kelpwick-notes/front;
    error_page 404 /404.html;
    if ($new_uri) { return 301 $new_uri; }                 # relative Location (absolute_redirect off)
    location / { try_files $uri $uri.html $uri/index.html =404; }
    location ~ ^/notes/[a-z0-9-]+$ { rewrite ^ /note.html break; }
    location ~ \.(css|js|svg)$ { expires 7d; }             # Cache-Control: max-age=604800
    location = /sitemap.xml { root /srv/kelpwick-notes/public; }
    location = /feed.xml    { root /srv/kelpwick-notes/public; }
    location /api/events { proxy_pass http://notes_api; proxy_buffering off; proxy_read_timeout 1h; }
    location /api/      { proxy_pass http://notes_api; }
    location /internal/ { proxy_pass http://notes_api; allow 127.0.0.1; deny all; }
}
```

Static answers have `Server: nginx`, `Content-Type` without a charset (`text/html`, `text/css`,
`application/javascript`, `text/plain`, `text/xml`), and nginx's `ETag`/`Last-Modified` from the file.
A `POST` to a static page is nginx's `405 Not Allowed`. The redirect table, `back/redirects.map`, sends
these old addresses on with `301`:
- the old wiki (`/wiki/Rigging_Checklist`);
- the old blog posts, `/blog/<year>/<month>/<slug>/`, by a regular expression with a named capture;
- the early `/notes/<slug>.html` pages;
- `/notes/<slug>/` with a trailing slash;
- `/rss.xml`.

An old address that is not in the table gets the site's 404 page.

## Every address the front end calls

Static pages (`js/notes.js` picks what to do from `<body data-page>`):

| Address | Page |
|---|---|
| `/`, `/?tag=<tag>`, `/?deleted=<slug>` | `index.html`: newest notes, tag filter, "Load more", live updates |
| `/notes/<slug>` | `note.html` (by the rewrite): one note, its history, live updates |
| `/edit`, `/edit?slug=<slug>` | `edit.html`: new note, or edit and delete one |
| `/search?q=<words>` | `search.html` |
| `/about`, `/robots.txt`, `/feed.xml`, `/sitemap.xml`, `/css/site.css`, `/js/notes.js`, `/js/embed.js`, `/favicon.svg` | as named |

API calls (all send `Accept: application/json`):

| Method and address | Key | Answer |
|---|---|---|
| `GET /api/notes?limit=&tag=&after=` | none | `{"notes":[{slug,title,tags,rev,updated_at,excerpt}], "next": <cursor or null>}`. Newest change first. `limit` is 1 to 50 (default 10). `after` is the opaque `next` from the previous page |
| `GET /api/notes/<slug>` | none | `{slug,title,body,tags,author,rev,created_at,updated_at}` with `ETag` and `Cache-Control: no-cache`. `If-None-Match` gives `304`. Unknown is `404`; deleted is `410` |
| `GET /api/notes/<slug>/revisions` | none | `{"slug","current","revisions":[{rev,title,author,created_at}]}`, newest first |
| `GET /api/tags` | none | `[{"name","notes"}]`, counting live notes only |
| `GET /api/search?q=<words>` | none | `{"query","total","results":[{slug,title,snippet,updated_at}]}` |
| `GET /api/events` | none | server-sent events, below |
| `POST /api/notes` | write | `{title, body, tags?, slug?}` gives `201`, `Location: /api/notes/<slug>`, `ETag`, and the note. Without a slug, one is made from the title |
| `PUT /api/notes/<slug>` | write | `If-Match` is required. `{title, body, tags?}` gives `200`, a new `ETag`, and the note |
| `DELETE /api/notes/<slug>` | write | `204`. `If-Match` is optional; if sent, it must match. The delete is soft: `deleted_at` is set |

The widget `js/embed.js` runs on the club website (`https://kelpwick.example`, another origin). It calls
`GET /api/notes?limit=5` and listens to `/api/events` across origins.

## Conventions the front end depends on

- **API key**: writes need `X-Api-Key: <key>`. Keys are stored as the sha256 hex of the whole key in
  `api_keys.key_hash`, with a scope of `read` or `write`. The edit page keeps the key in
  `localStorage["kelpwick.apiKey"]`.
  - No key, or an unknown or revoked key: `401 unauthorized`.
  - A `read` key on a write: `403 forbidden`.
  - Each use sets `last_used_at`. The note's `author` becomes the key's `owner`.
- **ETags** are strong and opaque. Clients send back what they were given; nothing parses them. An ETag
  changes on every save.
  - `If-None-Match` takes a list, or `*`, and compares weakly: `W/"x"` matches `"x"`.
  - On `PUT`, a missing `If-Match` is `428 precondition_required`, and one that does not match is
    `412 precondition_failed`. The 412 carries the current `ETag` and a message naming the current
    revision; the edit page shows that message and keeps the user's text.
- **Server-sent events** at `/api/events` (`text/event-stream`, `Cache-Control: no-cache`):
  - The stream opens with `retry: 5000`. A comment ping is sent every 25 s.
  - Events are `note.created`, `note.updated` (data `{slug,title,rev,etag,updated_at}`) and `note.deleted`
    (data `{slug}`).
  - Each has an increasing numeric `id`. A client that reconnects with `Last-Event-ID` first gets the
    events it missed, from the last 100 kept in memory.
  - The note page re-fetches its note with `If-None-Match` when its slug changes, and says so in a banner.
    The list page reloads its first page.
- **CORS**: for an `Origin` in `CORS_ORIGINS`:
  - every API answer has `Access-Control-Allow-Origin: <origin>` and
    `Access-Control-Expose-Headers: ETag, Location`;
  - a preflight (`OPTIONS`) answers `204` with `Access-Control-Allow-Methods: GET, POST, PUT, DELETE,
    OPTIONS`, `Access-Control-Allow-Headers: Content-Type, X-Api-Key, If-Match, If-None-Match` and
    `Access-Control-Max-Age: 600`.

  Any other origin gets the same answers without these headers. Every API answer has `Vary: Origin`.
  No cookies are involved.
- **Search** is full-text:
  - Every word must match. The last word also matches as a prefix ("moor" finds "mooring").
  - Words are stemmed (porter, English), and deleted notes are left out.
  - Results are newest change first, at most 20.
  - `snippet` is HTML: escaped text around the first match, with every match in `<mark>`, and `…` where it
    was cut. The search page inserts it as HTML.
- **Errors** are flat: `{"error":"<code>","message":"..."}`. The codes are:
  - 400: `invalid`, `invalid_json`
  - 401: `unauthorized`
  - 403: `forbidden`
  - 404: `not_found`
  - 405: `method_not_allowed`, with `Allow`
  - 409: `conflict`, for a taken slug
  - 410: `gone`
  - 412: `precondition_failed`
  - 415: `unsupported_media_type`
  - 422: `invalid`
  - 428: `precondition_required`
  - 500: `internal`
- API JSON is `application/json` (no charset), with `Server: nginx`, since it passes through nginx.
- Timestamps are UTC, ISO 8601 with `Z` and whole seconds, in the database and in JSON.

## The nightly job

cron on the API host runs it at 03:15 UTC:

```cron
15 3 * * *  curl -fsS -X POST -H "Authorization: Bearer $CRON_TOKEN" http://127.0.0.1:8080/internal/cron/nightly
```

`POST /internal/cron/nightly` with `Authorization: Bearer <CRON_TOKEN>`. Anything else is `401`, and `GET`
is `405` with `Allow: POST`. In order, it:
1. prunes `revisions` to the newest 10 per note;
2. purges notes that were soft-deleted more than 30 days ago, with their tags and revisions;
3. optimizes the full-text index;
4. writes `GENERATED_DIR/sitemap.xml`: `/`, `/about`, `/search`, and every live note with its `lastmod`;
5. writes `GENERATED_DIR/feed.xml`: Atom, the 20 most recently changed notes;
6. records the run in `job_runs`.

It answers
`{"ok":true,"revisions_pruned","notes_purged","sitemap_urls","feed_entries","started_at","finished_at"}`.
Until the first run, `/sitemap.xml` and `/feed.xml` are 404, as on a fresh server. On the seed data, the
first run prunes 2 revisions of `tide-and-current-tables`, which has 12, and purges `old-mooring-fees`,
which was deleted on 2026-08-14.

## Database

There are 6 tables and 207 rows:
- `notes` 40, one soft-deleted
- `tags` 12, `note_tags` 69
- `revisions` 77: earlier versions, one row per replaced revision
- `api_keys` 4
- `job_runs` 5

SQLite adds `notes_fts`, an FTS5 index (porter) over `title` and `body` that triggers keep in step.
`postgres.sql` uses a generated `tsvector` column with a GIN index instead. `mysql.sql` uses an InnoDB
`FULLTEXT` index. Timestamps are ISO text in SQLite, `timestamptz` in PostgreSQL and UTC `DATETIME` in
MySQL.

Rows the journey relies on:
- `rigging-checklist`: revision 4, by Signe Tallow
- `galley-rota`: revision 2
- `tide-and-current-tables`: revision 13
- `old-mooring-fees`: deleted
- the newest note, `lost-and-found`

## Test API keys and tokens

| Key | Owner | Scope |
|---|---|---|
| `kwk_w_8f3a61c0d94e4b27a5c1e07b` | Petra Quayle | write |
| `kwk_w_2b7e90d4c1f84a6e9d3058aa` | Arno Brightwater (harbour office) | write |
| `kwk_r_5c19e8f7a2d04b63b8e4f1d0` | Club website | read |
| `kwk_w_0d4c7a9e3f1b4e58a2c6b913` | Dunstan Reef | write, revoked 2025-02-01 |

The database holds only their sha256 hashes. The cron token used in tests is
`test-only-cron-token-51e0b7a2c9d4`.

## Left out

- **The events buffer is not durable**: the last 100 events live in memory, so a restart forgets them.
  Event ids start from the clock, so an old `Last-Event-ID` never hides new events.
- **No rate limiting**: the real nginx had `limit_req` on `/api/`. Limits do not show in a short journey.
- **No gzip**: not visible to the front end.
- **No IP check on `/internal/`**: the `allow 127.0.0.1` cannot be seen from a test client on the same
  machine, so the token is the only check.
