# Systems refactor, phase 2: free back ends — implementation plan

> Follows phase 1 (`2026-12-01-systems-phase1.md`); assumes systems exist, each with its own database and routing.
> Same global constraints as phase 1 (toolchain, clippy, Chinese-first text, nothing pushed). Process rule from the
> owner (2026-12-01): build every feature first; test and review at the end. While building: compile, clippy, and
> each piece's own new tests only; the three-way suite runs once, at the end.

**Goal:** a system's back end is shaped by the AI to whatever its front end asks, at any address, over tables the AI
makes, with no fixed building blocks; structure and code changes are tried in a draft and published as one; the
back office edits the AI-made tables through forms the AI describes; an interface description is always kept.

**Spec:** `docs/superpowers/specs/2026-12-01-systems-refactor-design.md`, principles 3-8 and "The back office".

## Decisions taken for this phase (for the owner's review in the morning)

1. **Two databases per system.** `data.db` keeps what the harness itself keeps for the system (site files, members,
   sessions, history, search, the old building blocks). `app.db` is the site's own data: the tables the AI makes,
   nothing else. Taking a system out hands over `app.db` (principle 6). On Postgres: two schemas, `sys_<name>` and
   `app_<name>`.
2. **The back end lives in the system's files, under `_server/`**: `routes.js` (method + address pattern → handler
   module), handler modules, `migrations/NNN-name.sql` (the shape of `app.db`, in order), `forms.json` (how the back
   office shows each table), `interface.md` (what the front end may call: the description that leaves with the
   system). All drafted, published, versioned and restored like other site files.
3. **Handlers** run in the same QuickJS sandbox as today's functions (`src/func.rs`: time, memory and call caps, one
   transaction per run, no network but registered outside services), with `req`, `reply`, the member, and `sql(text,
   params)` / `sql.one` / `sql.run` over **their own system's `app.db` only**. `db.*` over the old collections stays
   available during the move. A route may claim any address except the harness's own (`/admin`, `/_hc`, `/api/v1`,
   `/mcp`, `/account`) and the 端 folders of other systems.
4. **Drafts of structure and code.** A draft of a system has a draft copy of `app.db` (made when the first draft
   migration is written; SQLite: a file copy; Postgres: a schema copy) on which draft migrations run and the preview's
   back end answers. Publishing applies the pending migrations to the live `app.db` inside one transaction, after an
   automatic backup of it, then switches the code; any failure leaves the live system as it was. Taking a release
   back restores that backup's structure **and keeps rows written since only where they still fit** — so a
   migration the AI writes must be additive, or say plainly what it drops; the publish review shows each migration
   in words. `ponytail:` no merge of rows written to the draft copy: the draft copy is for trying, live data is
   written live.
5. **Data edited by hand in the back office goes live at once**, with every row's history kept (who, when, before,
   after) and one-click undo, because a draft copy of data would fight with data the site writes meanwhile. Structure
   and code stay drafted. (Records of the old blocks keep their drafts as today.)
6. **The interface description** is checked on every publish: each route in `routes.js` must have its entry in
   `interface.md` (address, method, what it takes, what it answers, who may call it); a publish that adds a route
   without one is refused with the list.
7. **The AI's tools** for a system: read and write `_server/` files and site files (existing file tools with
   `system`), `add_migration`, `run_sql_read` (SELECT only, on draft or live `app.db`), `try_route` (call a route as a
   made-up member against the draft, writing nothing kept), `describe_tables` / `set_forms`, and `check_system`
   (every route answers, every route described, every table in `forms.json`, migrations apply on a fresh copy).
   Outside agents get the same over MCP.

## Tasks

1. **`app.db` per system** — opened beside `data.db` with its own writer and readers; created empty for new and
   converted systems; included in backup, restore, convert and export. Tests: two systems' `app.db` never meet.
2. **Migrations** — `_server/migrations/*.sql` applied in order, recorded in `data.db` (`app_migrations`); the draft
   copy and its lifecycle (decision 4); publish applies, backup first, all or nothing; taking back. Tests: a draft
   migration is visible in the preview's back end only; publish applies; a failing migration leaves live unchanged;
   taking back restores; rows written live between draft and publish survive an additive migration.
3. **Routes and handlers** — `routes.js` read from published (or draft, in preview) files; the request path checks
   a system's routes before its pages; `sql` in the sandbox bound to that system's `app.db`, live or draft. The
   reserved addresses. The wall: a handler cannot reach another system or `data.db` tables. Tests for each.
4. **The interface description** — parsed sections of `interface.md`, the publish check (decision 6), and the tool
   to read it.
5. **Forms over free tables** — `forms.json` (table, title column, fields with plain labels and kinds: text, long
   text, number, money, date, yes/no, picture, file, choice, link to another table), the back-office pages that
   list, search, filter, edit, add and delete rows through it, row history and undo (decision 5). Follows the
   admin's look and words; zero learning (`manual-editing-zero-learning`). Tests by address and by role.
6. **The AI's tools** (decision 7) and the admin assistant's instructions: how to grow a back end for a front end
   (read what the pages call, write migrations, routes, handlers, the description and forms, then `check_system`).
7. **The member assistant on free back ends** — the surface assistant merged on 2026-12-01 calls a system's routes
   the way it calls functions today (reads tried, changes waiting for the member).
8. **Accounts owned by the system** (phase 1 decision 4, deferred to here): one list of people per system with roles;
   each 端 says which roles come in; a converted system keeps today's per-端 lists working until moved.
9. **READMEs.** (The three-way suite and the review come at the end of all phases.)
