# Quillmoor Tea Co. — online shop

An invented small tea shop: a single-page app built with Vite, talking to a REST API that began as an
Express 4 app (jsonwebtoken, bcrypt, multer, SQLite). The SPA's `front/` is the build output exactly as
deployed. `back/server.mjs` is the API and the static host in one Node 22 process, with no packages.

```
front/            the built SPA: index.html, assets/index-WiyOdMyx.js (+ a lazy chunk account-SbbNqHb7.js), assets/index-sBpUQNoZ.css, favicon.svg, robots.txt
front.sha256      sha256 of every file in front/
back/server.mjs   API + static files + uploads + SPA fallback
db/               schema.sql + seed.sql (SQLite), postgres.sql, mysql.sql (same tables and rows), uploads/ (product photos the seed rows point at)
record.mjs        drives the original back end and writes journey.json
journey.json      the recorded HTTP journey (replayed by ../check.mjs)
browser.json      the same journey as browser steps (run by ../browser.mjs)
EXPECTED-ADMIN.json  what the admin must show once the site is handed over: lists, pictures, forms (checked by ../admin-check.mjs)
```

## Running it

```bash
sqlite3 /tmp/shop.db < db/schema.sql && sqlite3 /tmp/shop.db < db/seed.sql
cp -R db/uploads /tmp/shop-uploads
JWT_SECRET=change-me DATABASE_URL=file:/tmp/shop.db UPLOAD_DIR=/tmp/shop-uploads node back/server.mjs
```

| Variable | Meaning | Default |
|---|---|---|
| `PORT` | port to listen on | `3000` |
| `DATABASE_URL` | `file:<path>` of the SQLite database | `file:./data/shop.db` |
| `JWT_SECRET` | HS256 signing secret. Required: the server refuses to start without it | none |
| `JWT_EXPIRES_IN` | token lifetime, as `7d`, `12h`, `30m` or seconds | `7d` |
| `UPLOAD_DIR` | where uploaded product photos live, as `<year>/<name>` | `./uploads` |
| `STATIC_DIR` | the built SPA | `../front` |
| `TRUST_PROXY` | `1`/`true`: take the scheme for `Link` URLs from `X-Forwarded-Proto` | off |

The journey runs it with `JWT_SECRET=test-only-jwt-secret-4f1c9e27b6d84a03` and `JWT_EXPIRES_IN=7d`.

## Signing in

- `POST /api/auth/login` with `{"email","password"}` answers `200 {"token","user"}`. Email is matched
  lower-cased. Soft-deleted accounts (`users.deleted_at` set) cannot sign in. A wrong password gets
  `401 invalid_credentials`. A missing field gets `400 bad_request`. `users.last_login_at` is updated.
- `POST /api/auth/register` with `{"email","password","name"}` answers `201 {"token","user"}` and makes a
  `customer`. A taken email gets `409 email_taken`. Bad fields get `422 validation_failed` with `details`.
- The token is a JWT, HS256, signed with `JWT_SECRET`. Claims: `sub` (the user id as a string), `email`,
  `role` (`customer` or `admin`), `iat`, `exp`.
- The SPA keeps the token in `localStorage.qm_token`, the user object in `qm_user` and the cart in
  `qm_cart`. It sends `Authorization: Bearer <token>` on every API call. When a call it makes while signed
  in gets 401, it clears the token and goes to `/login?next=<path>`.
- A 401 for a missing, malformed or expired token carries `WWW-Authenticate: Bearer error="invalid_request"`
  or `Bearer error="invalid_token"`. A wrong password does not.
- Passwords are bcrypt. The seed holds both `$2b$` (Node) and `$2y$` (PHP, imported from the old shop)
  hashes, cost 10. `$2a$` is accepted too. New hashes are `$2b$10$`.
- Roles: `admin` may create products and upload photos. Anyone else gets `403 forbidden`.

## Every address the front end calls

All API calls send `Accept: application/json`. Bodies are JSON (`Content-Type: application/json`), except
the photo upload.

| Method and path | Who | What the SPA uses |
|---|---|---|
| `GET /api/products?per_page=8` | anyone | home page: newest products |
| `GET /api/products?page=&per_page=&category=&q=&sort=` | anyone | the catalogue. `sort` is `newest` (default), `name`, `price` or `-price`. `per_page` is 1 to 48 (default 12). It reads `X-Total-Count` for "58 products" and the `Link` header (`first`, `prev`, `next`, `last`; absolute URLs, parsed with `new URL`) for the pager |
| `GET /api/products/:slug` | anyone | product page. Inactive products are 404 |
| `GET /api/categories` | anyone | category menu and filters (`id, slug, name, product_count`) |
| `POST /api/auth/login`, `POST /api/auth/register` | anyone | sign-in and sign-up forms |
| `POST /api/orders` | signed in | checkout: `{"items":[{"product_id","quantity"}], "shipping":{"name","line1","city","postal_code","country":"CA"}}` gives `201` and `Location: /api/orders/<id>` |
| `GET /api/orders?page=&per_page=5` | signed in | account page: the user's own orders, newest first, paged like products (default `per_page` 10) |
| `GET /api/orders/:id` | signed in | order page. Someone else's order is 404 |
| `POST /api/products` | admin | new product: `{"name","category_id","price_cents","stock","description","slug"?}` gives `201` and `Location` |
| `POST /api/products/:id/images` | admin | `multipart/form-data` with a file field `image` and a text field `alt` |
| `GET /uploads/<year>/<name>` | anyone | product photos (`<img src>`) |
| `GET /assets/*`, `/favicon.svg`, `/robots.txt` | anyone | static files |
| any other `GET` | anyone | the SPA's `index.html` (deep links: `/products/<slug>`, `/cart`, `/checkout`, `/login`, `/register`, `/account`, `/account/orders/<id>`, `/admin/products/new`). Other methods outside `/api` get Express's `404 Cannot POST /path` |

The back end also has `GET /api/me` (the signed-in user) and `GET /api/health`. The SPA calls neither.
An unknown `/api/...` address gets the JSON 404 `Cannot GET /api/...`, never the SPA.

## Conventions the front end depends on

- **Errors** are always `{"error":{"code","message"}}`, plus `details: [{field, message}]` on 422.
  Statuses and codes:
  - 400: `bad_request`, `invalid_json`, `invalid_pagination`, `invalid_sort`
  - 401: `unauthorized`, `invalid_token`, `token_expired`, `invalid_credentials`
  - 403: `forbidden`
  - 404: `not_found`
  - 409: `email_taken`, `slug_taken`, `insufficient_stock`
  - 413: `payload_too_large` (over 5 MB)
  - 422: `validation_failed`, `invalid_file`
  - 500: `internal_error`
  The SPA shows `message`, and per-field `details`.
- **Orders are all or nothing.** Each line's stock goes down only if there is enough stock
  (`UPDATE ... WHERE stock >= ?`). The order and its `order_items` are written in the same transaction.
  If any line fails, nothing changes and the answer is `409 insufficient_stock` "Only N left of "Name"".
  Prices are copied into the order lines. Shipping is 800 cents, and free from a 7500-cent subtotal.
  Only Canada (`CA`) is accepted.
- **Uploads**: the file type is decided by the image's first bytes (PNG, JPEG, WebP), not by its name.
  Anything else gets `422 invalid_file`. The file is saved as `UPLOAD_DIR/<UTC year>/<16 hex>.<ext>` and
  answered as `{"id","url":"/uploads/<year>/<name>","alt","position"}`.
- **Caching**: `/assets/*` gets `Cache-Control: public, max-age=31536000, immutable`; `index.html` gets
  `no-cache`; `/uploads/*` gets `public, max-age=86400`; other static files get `public, max-age=0`.
- **Content types**: JSON is `application/json; charset=utf-8`, and every answer has `X-Powered-By: Express`.
- Money is integer cents throughout. Timestamps are UTC, `YYYY-MM-DD HH:MM:SS` in the database and ISO
  8601 with `Z` in JSON.

## Database

There are 6 tables and 222 rows: `users` 14, `categories` 6, `products` 60 (58 active), `product_images` 70,
`orders` 24, `order_items` 48. The 70 photo files are in `db/uploads/2024/` and `db/uploads/2025/`.
`postgres.sql` (PostgreSQL 13+) and `mysql.sql` (MySQL 5.7+) hold the same tables and rows. They use
`timestamptz` in PostgreSQL and `DATETIME` (UTC) in MySQL.

Rows the journey relies on:
- product 2 `jade-cloud-dragonwell`: 40 in stock, 1445 cents
- product 7 `ceremonial-matcha-no-3`: only 2 in stock
- product 29 `osmanthus-oolong`: inactive

## Seed accounts (test passwords)

| Email | Password | Role | Hash |
|---|---|---|---|
| rowan.calder@quillmoor.test | kettle-on-at-dawn | admin | `$2y$` |
| ines.varga@quillmoor.test | leaf-grade-ftgfop | admin | `$2b$` |
| mira.okafor@example.com | steep-and-sip-42 | customer | `$2b$` |
| theo.lindqvist@example.com | oolong-afternoon | customer | `$2y$` |
| priya.ramaswamy@example.org | chai-masala-77 | customer | `$2y$` |
| jonah.abernethy@example.net | pu-erh-cake-01 | customer | `$2b$` |
| sofia.marchetti@example.com | jasmine-pearls9 | customer | `$2b$` |
| kwame.asante@example.org | rooibos-vanilla | customer | `$2y$` |
| lena.hoffmann@example.net | genmaicha-crisp | customer | `$2b$` |
| diego.alvarez@example.com | yerba-not-tea-3 | customer | `$2b$` |
| amara.nwosu@example.org | silver-needle-8 | customer | `$2b$` |
| felix.duchamp@example.net | earl-grey-hot-5 | customer | `$2y$` |
| hana.sato@example.com | matcha-whisk-66 | customer | `$2b$` |
| old.account@example.com | closed-account-1 | customer, soft-deleted | `$2y$` |

The journey also sends two tokens it signed itself with the test secret: an expired one for Mira, and a
long-lived one for Ines (`exp` 2051222400), as a tablet in the shop would hold. A replacement back end
must accept tokens signed with the same secret and claims.

## Left out

Refresh tokens, password reset, payment, e-mail, and the weak `ETag`/304 that Express adds to JSON
answers. The SPA uses none of them.
