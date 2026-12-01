# Systems refactor, phase 1: where the data and the connections are today

A read of the code at 119792e (before the three merges of 2026-12-01; the merges add tables for the surface
assistant and member WeChat connections, `member_connections` among them, to be classified the same way). Input to
the phase-1 plan of `docs/superpowers/specs/2026-12-01-systems-refactor-design.md`. Paths are `src/` unless said.

## Tables

Almost all are made by `store::setup` → `structure` (`store.rs:94-238`); `convert::TABLES` (39, `convert.rs:17-23`)
is the list convert, `guarded`, backup and rehearse iterate.

- **Ledger**: admins (its `ends` column is a list of surface names), admin_sessions, preview_tokens, api_keys,
  login_attempts, llm_settings, web_search, shield_events, shield_blocked, skills, skill_files, connections (admins'
  chat apps).
- **System**: collections, records, views, site_files (first path segment = surface folder), options (`ends` key =
  the surface list), members (`surface` column; `one_name_per_surface` rebuilds the table), member_sessions,
  member_files, member_attempts, file_uses, schedules, record_feed, url_history, search / search_skip /
  search_stale, epochs (page-cache counters bumped by triggers), fn_log, hooks, hook_outbox, services, timer_runs,
  routine_state, routine_runs, hand_edits, releases, versions.
- **Unclear, to decide**: known_devices (admin and member rows together); notes (ledger by the spec, but drafted and
  published through `releases`/`versions`, `changes.rs:14,47,690`); publish_requests (an approval wall, but its
  targets are system things); site_settings (harness keys `admin_origin`, `end_subdomains` beside the system key
  `feed_pruned`); hooks (fire harness events `upgrade`, `publish_request`, `routine` into a system table).

## Connections

- `App` (`lib.rs`): one writer `conn` (80, `app.conn()` 191; its guard trims the WAL, refreshes Postgres search,
  calls `cache.wrote()`, 274-286), a readers pool (76, 288-356, `app.read()` 202), `pause_readers` for restore.
  `App::new` (143) also calls `services::home` and loads the shield. Per-environment state on `App`: `cache`,
  `feed_at`, `fn_writes`, `fn_turns`, `many_langs`, `end_subdomains`, `admin_origin`.
- `db.rs`: `Connection` = SQLite or Postgres (540-561); readers (583-603); test helpers `open_in_memory`,
  `open_scratch`, `open_schema` (646-659); locks; `create_fts_table`. Postgres SQL translated in `db/pg.rs`.
- `store.rs`: `open` = `connect` + `setup` (75-85); Postgres differs in triggers, search refresh, advisory lock.
- `main.rs`: `HC_DB` (default `data/harness.db`) or `HC_DATABASE_URL` (102-106); `server.lock` for SQLite.
- Modules that touch **both** kinds on one connection: web/settings.rs, web/admin.rs, chat.rs, web/chat.rs,
  web/mod.rs, main.rs, backup.rs, api.rs, web/address.rs, rehearse.rs, web/ops.rs, tools/mod.rs. Ledger only:
  channels/*, web/session.rs, auth.rs (but 351 mixes), llm, skills, shield, websearch. The rest are system only.

## Where a request meets its surface

The one place to decide "which system": `web::security_headers` (`web/mod.rs:366-424`), after the shield, where
`address::plan` resolves host and path (subdomain or folder, `web/address.rs:76-126`), `members::at_surface` sets
`x-hc-surface`, and `address::route` builds the `Address` extension. Paths shared by every host carry no surface
(`/api`, `/uploads`, `/account`, `/_hc`, `/mcp`, `/sitemap.xml`, `/robots.txt`): only Host or Referer
(`members::sent_from`) tells. `ends.rs`: `load` (230), `of` (236), `door` (249), `accounts_in`/`accounts_at`.

## Outside the database

`data_dir`: `harness.db`, `uploads/` (member files in `uploads/m/`), `thumbs/`, `backups/`, `versions/` and
`.rehearsal/` (harness), `secret.key` (harness, but it also seals system secrets: services, hooks), `chatgpt.json`,
`tls/`, `claude-code/`, `server.lock` (harness). backup.rs zips the whole DB plus uploads; export.rs writes the
static site plus uploads; convert.rs moves the whole environment between engines.

## Tools and admin pages

Of the 65 tools almost all need a system: collections, records, views, search, publish, versions, releases,
schedules, translations, site settings, member login/signup, check_page, functions, ends, services, timers,
routines, members, media, site files, wrap, check_end, site bundles. Not: rehearse_upgrade, and notes if notes stay
in the ledger. Entry points: `tools::call`/`call_on` from api.rs (with `/mcp`), chat.rs, web/canvas.rs,
web/content.rs, web/toolbox.rs, rehearse.rs. Admin pages over system data: content, sheet, people, simple, canvas,
admin (env, fit, wrap, runs, timers, publish, releases, restore), chat (requests, undo), toolbox, settings (notes,
name, languages, hooks, services, backup), ops (members per surface). Ledger only: session, upgrade, channels,
address, and the settings sections for keys, admins, model, skills, web search.

## Tests

`tests/common/mod.rs`: `db()` gives SQLite in memory, a file with `HC_TEST_FILE`, a Postgres schema with
`HC_TEST_DATABASE_URL`; `store()`, `app()`, `app_on`, `app_at`, `pooled_app`, `another_server`; actors `builder`,
`editor`, `reader`; `ok`/`err`. About 121 of 131 test files use it; tests make 548 `app.conn()` calls of raw SQL on
the one database. A dozen build `App::new` themselves (cache, round_three, shield, admin_auth, convert,
stress_fixes, readers, address, backup, member_files, previous_release) and `src/rehearse.rs:1013`.

## Traps

- One-connection mixes: `auth.rs:351` (schedules joined with api_keys), `backup.rs:250` (one batch clears ledger and
  system sessions), `Reach::of` (ledger `admins.ends` with system `site_files`/`collections`), chat.rs (`admins.prefs`
  beside system tables).
- App-wide singletons that assume one database: the page cache with per-database `epochs` triggers, `feed_at`,
  `fn_writes`, `Writer::drop` refreshing search, and the background workers that loop over one database
  (`schedule::run_due`, `media::sweep`, `feed::prune`, `hooks::run`, `timers::run`, `routines::run`, `ops::run`,
  `main.rs:412-442`).
- guarded / convert / backup / rehearse all iterate the one `convert::TABLES`, and a test pins `setup` to it.
- `secret.key` seals system secrets too: a system taken out could not unseal them.
- `previous_release.rs` runs the last release on the database `setup` makes: the upgrade path must keep working.
