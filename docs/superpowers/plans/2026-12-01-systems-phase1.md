# Systems refactor, phase 1: systems as containers — implementation plan

> For agentic workers: carry this out task by task, test-first, committing after each task. Each task ends with the
> whole suite green on SQLite in memory and clippy clean; the last task also runs SQLite on file and Postgres.

**Goal:** the harness keeps its own small ledger apart from site data, and holds any number of systems, each with its
own database, files, uploads, accounts, timers, hooks and caches, with requests routed to their system. Today's
building blocks (collections, records, rules, record pages, the content API, functions) keep working *inside* each
system, so every site that works now works after.

**Spec:** `docs/superpowers/specs/2026-12-01-systems-refactor-design.md` (principles 1, 2, 5, 8; "Databases";
"Phases", phase 1). **Map of the code:** `docs/superpowers/plans/2026-12-01-systems-phase1-map.md` (read it first:
tables, connections, the request path, the traps).

## Global constraints

- Toolchain `cargo +1.98.0 … --locked`, `CARGO_BUILD_JOBS=6`, tests `-- --test-threads=4`. Three ways: plain;
  `HC_TEST_FILE=1`; Postgres with `HC_TEST_DATABASE_URL=postgres://postgres:<password>@127.0.0.1:5433/postgres`
  (password from `docker inspect hc-pg`, never printed). Clippy `--all-targets -- -D warnings`.
- Interface text: Chinese first, English lines in `src/i18n/en.tsv`; plain words; the owner reads no code.
- The kernel names no business concept; no example app's needs become built-ins.
- Nothing is pushed, tagged or deployed. Work on branch `worktree-upgrade-base` in
  `/Users/hongjiazhao/Desktop/code/cms-harness/.claude/worktrees/upgrade-base`. Never touch the main checkout.
- Every `ponytail:` ceiling written where it is left.

## Decisions taken for this phase (the owner decides products, not these)

1. **Layout of the data folder.** `data/ledger.db` (always SQLite). Each system: `data/systems/<name>/data.db` (or a
   Postgres schema `sys_<name>` of `HC_DATABASE_URL` when that system is on Postgres), `data/systems/<name>/uploads/`,
   `…/thumbs/`. Harness-only things stay at the top: `versions/`, `.rehearsal/`, `backups/`, `secret.key`,
   `chatgpt.json`, `tls/`, `claude-code/`, `server.lock`.
2. **What an existing environment becomes.** One system named `site`, holding all its surfaces as its 端 and all
   its data, unchanged. Splitting it (for example a company's 官网 and its staff system) is a later, explicit step (task 7), never automatic.
   On first start of this version an old layout is converted: ledger tables are copied into `ledger.db` and dropped
   from the old database, which then becomes system `site` (SQLite: the file is moved under `systems/site/`;
   Postgres: its tables stay where they are and are registered as system `site`). A backup is taken first. Going
   back to an older version across this change is by that backup (the rehearsal and the upgrade page must say so).
3. **Unclear tables.** `known_devices`: admin rows in the ledger, member rows in their system (same table name in
   both). `notes` stay with the system (what the AI knows about that site), drafted as today. `publish_requests`:
   system. `site_settings`: `admin_origin` and `end_subdomains` move to the ledger, the rest stays. `hooks`: system;
   an environment-wide event (an upgrade) is fired into every system's hooks.
4. **Accounts in this phase** stay per 端 inside a system, as today (the owner's rule that each surface has its own
   people still holds for a converted environment). Accounts owned by the system, with roles, come with the move to
   free back ends; nothing in this phase may make that harder.
5. **Which system a request is for** is decided once, at the front door (`web::security_headers`, after the shield):
   from the 端 the host or the first path segment names (an 端 name is unique across the environment), else system
   `site`. Shared paths (`/api`, `/account`, `/_hc`, `/sitemap.xml`, `/robots.txt`) take the system of the 端 named
   by host, else of `members::sent_from`, else `site`. `/mcp` and `/api/v1/tools` take a `system` argument (default:
   the only system, or `site`). Uploads of system `site` keep `/uploads/…`; another system's are `/uploads/~<name>/…`.
6. **The back office** shows one system at a time with a switch at the top of the sidebar when there are several; an
   admin's reach (`admins.ends`) names 端 as today, and now also implies their systems.
7. **Until every caller names its system, `App` derefs to system `site`** (task 1): `app.conn()`, `app.read()`,
   `app.cache`, `app.fn_writes` and the rest of a system's state are `site`'s, so code and tests written before
   systems compile unchanged. `App` keeps `site: Arc<System>` beside the `systems` map for that (a reference cannot
   be lent out through the map's lock). Tasks 4 and 5 move callers to `app.system(…)` / the request's system; the
   deref goes when none is left.

8. **The ledger in its own file (task 2).** `data/ledger.db`, always SQLite; system `site` is `data/systems/site/data.db`
   (or `HC_DATABASE_URL`). Uploads stay at `data/uploads/` until a task moves them. `HC_DB` now only names where an
   environment from before systems kept its one database (converted at start, `store::convert_old`; the old file
   is kept as `harness.before-systems-<time>.db`, the backup as `backups/before-systems-<time>.zip`). The
   conversion raises `versions/state.json`'s floor to its own version, so nothing older is switched to again; the
   release that carries it must also have `back_to` = its own version in its notes (the update panel then says
   that going back is by the backup).
9. **Which tables.** `convert::LEDGER_TABLES` / `SYSTEM_TABLES` (`convert::ledger_only()`, `all_tables()`).
   `site_settings` and `known_devices` are in both: the ledger's rows are `store::LEDGER_ROWS`: settings `admin_origin`
   and `end_subdomains`, and devices `admin:<id>`. The shield, model settings, web search, skills and admins' chat
   apps (`connections`) are the ledger's; the surface assistant's tables (`surface_assistants`,
   `member_connections`, `assistant_notes`) a system's.
10. **Names and lock order.** A connection to the ledger is called `ledger`, and a function working on the ledger
    takes `ledger: &Connection` (`tests/ledger_apart.rs` holds `src/` to it). Never wait for a system's connection
    while holding the ledger's writer: a restore takes a system's writer, then the ledger's. Read what a system
    says first (`web/settings.rs`' `chosen`), then take the ledger.
11. **Backups (until task 6).** An archive is `ledger.db` + `systems/site/data.db` + uploads (`backup.json` format
    2); an archive from before systems (`harness.db`, format 1) still restores: its ledger is split out as at a
    conversion. A switch's saved copy (`before-upgrade-…db`) is system `site` alone; a rehearsal copies the ledger
    too, to `.rehearsal/ledger.db`, and a copy from before systems is split there by the version rehearsed.
12. **Gone from inside a publish.** A publish sees one system, never the ledger: a routine whose admin is gone is
    no longer refused at publish (it fails when it runs, `no_admin`), and a content request's key is checked by
    the caller (`access::viewer` takes `keyed`). A version being switched to checks the old database's pages before
    it converts it, so a failed check hands back an unconverted folder (a failure of `confirm` after that does not:
    ponytail in `main.rs`).
13. **Many systems (task 3).** The ledger's `systems(name, title, engine, location, created_at)` lists them; `site`
    is put in it by `App::new` (`systems/site/data.db`, or `HC_DATABASE_URL`). A new one is `systems/<name>/data.db`
    (location relative to the data folder) or, with `engine: "postgres"`, the schema `sys_<name>` (`-` as `_`) of
    the server `App::postgres` names (`HC_DATABASE_URL`); its folder `systems/<name>/` holds its `uploads/` and
    `thumbs/`. `site`'s `dir` stays the data folder, so its uploads stay at `data/uploads/` (task 6 may move them).
    `System::home` is the data folder, where a function's services find the server's key. Names: lowercase
    letters, digits and `-`, a letter first, no `-` last, at most 32; `site` and `ledger` reserved. Made or deleted
    by the top account alone (looked up in the ledger by the actor's email; no key). Delete: confirm is the name
    again; a backup first (`backups/system-<name>-<time>.zip`: format 2 without a ledger, restored alone with task
    6), then it is taken out of `App` (no new request finds it), its ledger row deleted, its schema dropped or folder
    removed. `main` opens every listed system at start (`systems::open_all`). **Every tool takes `system`** (taken
    out of the arguments in `tools::call`; default `site`) from this task on, so tests and `/mcp`, `/api/v1/tools`
    reach any system; task 5 still shows it in the tool specs, gives `Reach` per system and the default for an
    admin whose 端 are elsewhere. Meanwhile an admin with 端 of their own may name only a system holding one.
14. **Routing (task 4).** `web::Sys` is the request's system, set in `security_headers` by
    `address::system_for`, in this order: an upload by its address (`/uploads/…` `site`'s whatever page asks,
    `/uploads/~<name>/…` that system's, an unknown name `site`'s and so not found); an 端's own host (`Plan::End`);
    a shared path (`address::shared_path`, so also a form's `POST /<collection>/new`) by the 端 of
    `members::sent_from`; else the 端 the first path segment names; else `site`. A site language's prefix is not
    looked through (`/en/bend/` is `site`'s). Another system's media paths are `/uploads/~<name>/<file>` and
    `/uploads/~<name>/m/<file>` as stored in its records (`System::upload_url`; `media::member_files_in` reads
    both). An 端 name's uniqueness is checked on `set_end` and `wrap_project` (`ends::taken_elsewhere`), reading
    the other systems while this one's writer is held. The surface assistant's `Who` carries its system (its
    conversation key `web:~<system>/<surface>:<member>`, `site`'s unchanged); members' WeChat stays `site`'s, refused on another system
    until task 6. Still `site`'s until tasks 5 and 6: the back office, the admin's preview, timers, schedules,
    routines, hooks, sweeps, the feed's pruning, export. The member cookie has one name for all systems.
15. **The back office and the tools per system (task 5).** Whom a system is for: `systems::reaches` (one with the
    whole environment: every system; one given 端: a system holding one of them, drafted or live, the site itself
    `""` being `site`'s) and `systems::may` (also `site` for one who reaches none, where they are shown nothing).
    A call or a page that names no system is on `systems::for_actor`: `site` for the whole environment, else `site`
    when it is theirs, else the first system holding one of their 端 (`App::systems` lists `site` first, then by
    name). A system they may not work on is answered as one that is not there: a tool says no such system, a page
    404. Every system tool's spec shows `system` (`tools::SYSTEM_ARG`); the harness's own tools (`list_systems`,
    `create_system`, `delete_system`, `rehearse_upgrade`) do not. The back office and the chat call
    `tools::call_in(app, sys, …)`, which drops any `system` in the arguments. **The system shown** is the one the
    address names (`?system=<name>` on any back-office address, which the switch's links are), kept per browser
    in the cookie `hc_system`, else `for_actor`'s; `guard` puts it in `web::Sys` for the admin's pages, and the
    handlers take `web::Office` (the harness, derefs to `App`, and `sys`). The switch is at the top of the sidebar
    when the admin reaches more than one system. Picking another system by address ends the admin's conversation
    when it is not running. **The admin's chat** is about the system of the page it was started on
    (`Conversation::system`, set by its first message, `chat::start_in`); its tools get that system and are not
    told `system`; a routine's run is about its own system; a chat app's conversation starts on the admin's
    `for_actor` system. **The preview** token carries its system (`preview_tokens.system`, ledger). **Settings**:
    notes, name, languages, hooks and services are the shown system's; a key revoked cancels its waiting schedules
    in every system. **Ops** lists every system's 端 with its system and its accounts; the server's readings sum
    every system's readers, caches and files. The chat's `left` drafts (`chat::Store::left`) are named with their
    system (`<system>/<target>`).
16. **Workers, backups, convert and export per system (task 6).** The rounds go over every system, one after another:
    scheduled publishes, the members' files swept, the change feed pruned (`main`), notifications sent
    (`hooks::deliver_due`), timers (`timers::run_due`), routines (`routines::run`, each run about its own system),
    the 端 the operations page counts (`ops::run`). An environment-wide event (`upgrade`) goes into every system's
    hooks (`hooks::fire_everywhere`). Members' WeChat connections are their system's (`Owner::Member(system, id)`,
    workers by system and connection, conversation `wx:<id>` for `site`, `wx:~<system>:<id>` for another).
    **A whole backup** (format 2) is `ledger.db`, `systems/<name>/data.db` for every system, `site`'s uploads under
    `uploads/` and another's under `systems/<name>/uploads/`, and `backup.json` with each system's name and title.
    Restoring it puts each system of the archive into the system of its name, kept where it is now (its engine and
    place unchanged); one the harness does not hold is made as a SQLite file of its own; one the harness holds and
    the archive does not is taken out of the harness (its data stays where it was, and in the backup taken first).
    **One system's backup** is its database and uploads without the ledger (`backup::export_system`; the backup a
    delete takes is one); `backup::restore_system_live` restores one system alone out of it or out of a whole
    backup, leaving the ledger and the other systems; a deleted system is made again from it. The settings page
    offers both for the system shown (the top account alone); the command line takes a system's name after the file
    (`backup`, `restore`, `export`). **Convert** is the top account's tool `convert_system` (`sqlite` ↔
    `postgres`, a backup of the system first, then its database is copied into the new place and put in under the
    same `System` while its writer is held and its readers paused (`System::replace`); the old file or schema then
    goes). `site` is not converted this way: its place follows `HC_DATABASE_URL`, and `cms-harness convert` still
    pulls a whole database into it. **Export** is one system's static site: a system other than `site` writes the
    pages and files of its 端 and its uploads under `uploads/~<name>/`, without the site's `sitemap.xml`,
    `robots.txt` and not-found page. **Before a switch of version** the ledger and every system are saved, each a
    file `before-upgrade-<version>[-ledger|-system-<name>]-<time>.db`, all checked; the three newest switches are
    kept. A rehearsal still copies system `site` and the ledger (ponytail in `rehearse::Copy::make`).

## Tasks

### Task 1 — `System`: the database handles and per-database state, moved off `App` (no behaviour change)

Files: `src/lib.rs`, new `src/systems.rs`, everything that calls `app.conn()` / `app.read()` only through those.
- Make `struct System { name, dir, conn: Mutex<Connection>, readers, cache, feed_at, fn_writes, fn_turns,
  many_langs, epochs/search refresh in its writer guard }` with `conn()`, `read()`, `pause_readers()`.
- `App` holds `ledger: System`-like handles (same type, its own `cache` unused) and `systems:
  RwLock<BTreeMap<String, Arc<System>>>`. For now both point at the one existing database: `App::new` builds the
  ledger and system `site` over it. `app.conn()` / `app.read()` stay as "system `site`" so the code compiles
  unchanged; add `app.ledger()` and `app.system(name)`.
- Tests: the whole suite unchanged and green. New `tests/systems_shape.rs`: `app.system("site")` exists;
  `app.ledger()` and `app.conn()` see the same data in this task.

### Task 2 — the ledger in its own file

Files: `src/store.rs` (split `structure` into `ledger_structure` and `system_structure`; `convert::TABLES` into
`LEDGER_TABLES` and `SYSTEM_TABLES`), `src/main.rs` (open `ledger.db`), every module the map lists as touching
ledger tables (auth, session, admin login, api keys, llm settings, web search, shield, skills, channels, settings
sections for those), the traps (`auth.rs:351`, `backup.rs:250`, `Reach::of`, chat's `admins.prefs`,
`site_settings` keys, `known_devices`).
- Every query of a ledger table goes through `app.ledger()`; a test helper `ledger_tables()` + a test that walks
  `src/` for SQL naming a ledger table on a system connection (a grep-style test like the existing layering test).
- `tests/common`: `app()` makes a ledger and system `site` as two databases (in memory: two connections; file: two
  files; Postgres: the ledger in SQLite, the system in the scratch schema).
- The old-layout conversion of decision 2, with its backup first, behind `store::open_environment(data_dir)`.
  Tests: an old single database converts (row counts kept, ledger tables gone from the system, admins still sign
  in, members still sign in, pages and functions answer the same); a converted environment starts again unchanged;
  a crash half-way (simulated) leaves the old database usable.
- `previous_release.rs` and the rehearsal: the last release can no longer run on the new layout; make the rehearsal
  convert a copy and check the new version on it, and say plainly on the upgrade page that going back across this
  version is by the backup taken before.

### Task 3 — many systems

Files: `src/systems.rs`, ledger table `systems(name PRIMARY KEY, title, engine, location, created_at)`, tools
`list_systems`, `create_system`, `delete_system` (top admin only; delete is a draft-free, confirmed, irreversible
act with its backup first), `src/main.rs` (open every system at start).
- A new system gets its own database (SQLite file, or `sys_<name>` schema when the environment runs Postgres and
  the system is made so), its own folders, and `system_structure`.
- System names: lowercase letters, digits and `-`, not `site`'s reserved words, at most 32.
- Tests: two systems' data never meet (a record, a member, a site file, a search hit, a function's `db` call of one
  is invisible from the other); deleting one leaves the other untouched.

### Task 4 — routing to the system

Files: `src/web/mod.rs` (`security_headers`), `src/web/address.rs`, `src/ends.rs` (an 端 now belongs to a system:
the `ends` option lives in each system's `options`; names unique across systems, checked on `set_end`),
`src/web/site.rs`, `src/web/func.rs`, `src/web/members.rs`, `src/api.rs`, `src/media.rs` (uploads paths),
`src/web/content.rs`.
- Decision 5. The chosen system rides in a request extension (`Sys(Arc<System>)`); handlers take it instead of
  `app.conn()`. The page cache is the system's.
- Tests: an 端 of system B by folder and by subdomain reaches B's pages, functions, members and uploads; the shared
  API from B's page reaches B; an unknown 端 falls to `site`; a member of A is a visitor on B.

### Task 5 — tools, the admin's chat and the back office per system

Files: `src/tools/mod.rs` (a `system` argument on every system tool, defaulting as in decision 5; `Reach` per
system), `src/chat.rs` and `src/web/chat.rs` (the conversation is about the system of the page it was started on;
its tools get that system), `src/web/admin.rs` and the admin pages of the map's list (the system shown), templates
(the switch at the top of the sidebar, only with more than one system; 系统 is the word), `src/web/ops.rs` (members
per system and 端).
- Tests: a tool call with `system: "b"` changes only B; an admin reaching only an 端 of B sees B alone and cannot
  name A; the chat started on B's page edits B.

### Task 6 — per-system workers, backups, convert and export

Files: `src/main.rs` (workers loop over systems: schedules, media sweep, feed prune, hooks, timers, routines, ops),
`src/backup.rs` (a backup holds the ledger and every system; restore of the whole; and a backup / restore of one
system alone), `src/convert.rs` (SQLite ↔ Postgres per system; the ledger is always SQLite), `src/export.rs` (one
system's static site), `src/release.rs` (the upgrade event fired into each system's hooks), the surface assistant
and member WeChat connections (merged on 2026-12-01: their tables are system tables; their workers per system).
- Tests: a timer of B runs on B; a backup restores both; one system restored alone leaves the other as it was;
  converting B to Postgres leaves A on SQLite.

### Task 7 — moving an 端 into a system of its own

Files: `src/systems.rs`, tool `move_end` (top admin; a confirmed act, backup first).
- Moves an 端's site files, its members (and their sessions, files, devices), the collections only it uses (by
  `reach::site_uses`; a collection also used elsewhere is refused with the list, never split silently), their
  records, versions, search entries and uploads they reference, into another system, existing or new.
- Tests: moving 端 `b` with its own collection and members leaves `a` working and `b` working on its new system;
  a shared collection refuses with names; a failure half-way leaves both as they were.

### Task 8 — the whole suite three ways, clippy, READMEs

- `README.md` / `README.zh-CN.md`: the data folder layout, systems, what an upgrade from an older version does.
- Run all three ways and clippy; fix what fails at its root.

## Done looks like

The branch with eight tasks committed, all green three ways and clippy clean, and a short report in Chinese for the
owner: what a system is now, what happened to an existing environment, what is not done yet (free back ends,
taking in and out, the preview, removing the old blocks), and every decision above that turned out differently.
