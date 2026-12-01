# Account Roles Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The back office's accounts are three roles, each managing the next: top admin 最高管理员, admin 管理员, editor 编辑.

**Architecture:** Storage does not change (`role = 'builder'` is the admin, `'editor'` the editor, `top`, `ends`). The role gives the rights (`auth::admin_actor`), reach (`reach::Reach`) says which surfaces a limited account is shown and offered, and every write still goes through `tools::call`, where `tools::scoped` checks a limited account's call against its reach. Pages a limited account may open stay a short list (`web::scoped_page`); Settings' accounts section is decided by one rule, `settings::manages`.

**Tech Stack:** Rust 1.98 (`cargo +1.98.0 … --locked`), axum, minijinja templates, SQLite or Postgres.

**Spec:** `docs/superpowers/specs/2026-12-01-account-roles-design.md`

## Global Constraints

- No migration: `admins.role` keeps `builder` / `editor`.
- Interface words: 最高管理员 / 管理员 / 编辑 (Top admin / Admin / Editor). 搭建者 / builder leave the interface; every new Chinese string gets a line in `src/i18n/en.tsv`.
- Every refusal holds for a form posted by hand; an account beyond someone's reach is answered as one that does not exist.
- Nothing of one customer's site in the kernel.
- Comments: plain English, what a thing does for its user and why; a deliberate simplification is `// ponytail: <ceiling, when to do more>`.
- Tests: plain, `HC_TEST_FILE=1`, Postgres (`HC_TEST_DATABASE_URL`), then clippy `-D warnings`. One `target`; build with `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_BUILD_JOBS=6` (disk is tight).
- No push, no merge into `main`, nothing on the live server.

## Decisions the spec left open

1. **A collection a limited admin makes before any file uses it.** A collection that no file of any surface uses belongs to no surface yet: every *admin* (not editor) with surfaces has it within reach, under 还没用上的内容, until a file of some surface uses it; from then on it is that surface's. Nothing new is stored. An admin is trusted, so seeing what nobody uses yet gives nothing away that matters; an editor still never sees it.
2. **Timers and routines.** A timer is of the surface whose folder holds the function it calls (the site's when it is in no surface's folder). A routine is of the admin it runs as. A limited admin sees those on 定时任务 and in `list_timers` / `list_routines`. Setting and removing stay with admins of the whole environment: both lists are published as one setting of the whole environment (`ponytail` in `tools/scoped.rs`).
3. **Operations.** A limited admin's page is the table of surfaces with their surfaces only. The server's readings, the traffic of the whole server, the shield and the block list are not sent to them, and they cannot block an address.
4. **A surface's settings.** `set_end` on a surface they have that already exists. The surfaces are one drafted list (`setting:ends`): it is within a limited admin's reach to publish when every surface that differs between draft and live is theirs.
5. **No "stopped" state.** The spec says an account is "stopped"; `admins` has no such state and storage is not to change. Removing an account ends its sessions at once and it can be added again: that is the stop.
6. **By-hand canvas.** The canvas keeps its hand edits as one document for the whole environment and writes files outside `tools::call`; it stays with admins of the whole environment. A limited admin changes pages by the chat and by the tools page.
7. **Editors and people.** The people tools (`list_members`, `create_member`, `set_member_*`, `move_member`) are refused to a signed-in editor in `tools::call`; API keys are untouched.
8. **The top account is always an admin.** `create_admin` never stores `editor` for the top account.

## Files

- `src/auth.rs`: `admin_actor` (limited admin keeps structure), `create_admin` (role names, top stays admin), `set_role`.
- `src/reach.rs`: head comment; `Reach` learns whether its actor builds (`builds`), unused collections, `owns` (a surface of theirs that exists), `setting:ends`, timers.
- `src/tools/scoped.rs`, `src/tools/mod.rs`: the tools of a limited admin; people tools refused to editors.
- `src/web/mod.rs`: `scoped_page` for a limited admin; route for the role change.
- `src/web/settings.rs`, `templates/settings.html`: accounts section and handlers (`manages`).
- `src/web/ops.rs`, `ops.js`, `templates/ops.html`: a limited admin's operations.
- `src/web/admin.rs`, `templates/nav.html`, `people.rs`, `simple.rs`, `toolbox.rs`: menus and pages by role.
- `src/chat.rs`, `src/main.rs`, `src/web/*.rs`, READMEs, `src/i18n/en.tsv`: words.
- Tests: `tests/reach.rs`, `tests/admin_reach_settings.rs`, new `tests/roles.rs`.

---

### Task 1: A limited admin keeps structure, in their surfaces

**Files:** `src/auth.rs`, `src/reach.rs`, `src/tools/scoped.rs`, `src/tools/mod.rs`; test `tests/reach.rs`, `tests/roles.rs`.

- [ ] Failing tests in `tests/roles.rs` (actors made with `auth::admin_actor`, tools called with `tools::call`):
  - `a_limited_admin_changes_templates_functions_and_structure_in_their_surfaces`: writes, edits and deletes `teacher/…` files and `teacher/_fn/…`; `update_collection` and `set_view` on a collection the surface uses; `set_end` title of `teacher`; publishes them.
  - `…_and_nothing_outside_them`: `write_site_file` to `student/x.html` and to `index.html` is `NOT_THEIRS`; `edit_site_file` / `delete_site_file` there answer as for a file that does not exist; `update_collection` of another surface's collection as for one that does not exist; `set_end` of another surface, of a new name, `delete_end`, `set_site_settings`, `set_site_notes`, `set_timer`, `upload_site_bundle` refused.
  - `a_collection_nobody_uses_yet_is_any_admins_and_no_editors`: a limited admin creates one, lists it, adds a record, then writes a file that uses it; a limited editor never lists it; once another surface's file uses it, it leaves the first admin's list.
  - `a_limited_editor_has_what_they_had`: no structure tool, no file write.
- [ ] `auth::admin_actor`: remove the `retain`; rewrite its comment.
- [ ] `reach.rs`: `Reach { builds: bool, .. }` from `actor.can(Scope::Structure)`; collections = used by their surfaces, plus (when `builds`) used by none; `owns(name)`; `target(Setting("ends"))` by difference; rewrite the head comment.
- [ ] `scoped.rs`: `within` takes the actor; arms for the structure tools, gated on `builds`; `trimmed` for `list_timers`, `list_routines`, `function_log`, `list_members`; `has` takes the actor.
- [ ] Update `tests/reach.rs::a_scoped_admin_changes_no_structure_whatever_their_role` to the new rule.
- [ ] Run `cargo test --test roles --test reach`; commit `roles: an admin limited to surfaces builds inside them`.

### Task 2: Editors: no people, no timers, no operations, no structure

**Files:** `src/tools/mod.rs`, `src/web/people.rs`, `src/web/admin.rs`, `src/web/simple.rs`, `templates/nav.html`; test `tests/roles.rs`.

- [ ] Failing test `an_editor_is_refused_by_address`: as a whole-environment editor and as a limited one, over HTTP: `/admin/people`, `/admin/e/<end>/people` (GET and POST), `/admin/timers`, `/admin/env/routine/1`, `/admin/ops`, `/admin/ops/data`, `/admin/basics`, `/admin/e/<end>/basics`, `/admin/new/content`, `POST /admin/env/collection`, `POST /admin/tools/write_site_file`, every environment-wide settings form, backup; and `tools::call` of each people tool.
- [ ] `tools::call` / `call_on` / `offered`: people tools need an admin's rights when the actor is a signed-in account.
- [ ] `people::Desk::at`, `admin::timers`, `admin::routine_run`, `simple::basics_page`: 404 for an editor. `nav`: no people, timers, basics for an editor.
- [ ] Commit `roles: an editor changes content and nothing else`.

### Task 3: Pages of a limited admin; operations and timers show their surfaces

**Files:** `src/web/mod.rs`, `src/web/admin.rs`, `src/web/ops.rs`, `src/web/ops.js`, `templates/ops.html`, `templates/nav.html`, `src/web/toolbox.rs`, `src/web/simple.rs`; test `tests/roles.rs`, `tests/reach.rs`.

- [ ] Failing tests: `a_limited_admins_operations_show_their_surfaces_only` (`/admin/ops/data` has their surfaces' rows, no `server`, `shield`, `machine`, `series`; `POST /admin/ops/block` is 404); `a_limited_admin_sees_the_timers_of_their_surfaces`; `a_limited_admin_opens_the_pages_of_their_surfaces` (basics of theirs 200, of another 404; new content 200, new surface 404; tools page 200 listing only offered tools).
- [ ] `scoped_page`: the added addresses, for an account that builds.
- [ ] `ops::may` → `Whose { Whole, Surfaces(Vec<String>) }`; `snapshot` cut down; `ops.js` and `ops.html` draw only what they are given.
- [ ] `admin::timers` filtered by reach; `nav` flags `timers`, `ops`, `basics`, `make_content`, unused content for a limited admin.
- [ ] Commit `roles: a limited admin's pages, operations and timers`.

### Task 4: Admins manage editors

**Files:** `src/web/settings.rs`, `templates/settings.html`, `src/web/mod.rs`, `src/auth.rs`; test `tests/admin_reach_settings.rs`.

- [ ] Failing tests: `an_admin_manages_editors_within_their_reach` (adds, re-scopes, resets, removes; sees only those); `an_admin_cannot_reach_past_their_own_surfaces` (a surface they lack, "whole" when limited, role `builder`: refused, nobody made); `an_admin_cannot_touch_admins_or_editors_beyond_reach` (ids answered exactly as an id that does not exist); `only_the_top_admin_turns_an_editor_into_an_admin`; `an_editor_manages_nobody`; update the tests that assert "nobody but the top account".
- [ ] `settings::manages(user, &Row) -> bool`, `within(user, ends)`, used by the page's list and by every handler; `POST /admin/settings/admins/{id}/role` (top only); `auth::set_role`.
- [ ] Template: the section for the top admin and for admins; role names; the role select only for the top admin; surfaces offered are the viewer's own.
- [ ] Commit `roles: the top admin manages admins, admins manage editors`.

### Task 5: Words

**Files:** `src/chat.rs`, `src/main.rs`, `src/web/{settings,channels,address,upgrade}.rs`, `src/tools/mod.rs`, `src/services.rs`, `src/backup.rs`, templates, `src/i18n/en.tsv`, `README.md`, `README.zh-CN.md`.

- [ ] 搭建者 / builder → 管理员 / admin wherever a person reads it; `cms-harness admin <email> [admin|editor]` accepts `admin` and still `builder`.
- [ ] The chat tells the assistant of a limited admin that pages, functions and structure of their surfaces are theirs to change; of a limited editor what it says today.
- [ ] `tests/i18n.rs` passes (every string has its English line); commit `roles: 管理员 and 编辑, the words`.

### Task 6: The whole suite three ways, clippy, pictures

- [ ] Plain, `HC_TEST_FILE=1`, Postgres; clippy.
- [ ] Pictures of the accounts section as the three roles see it, to `.claude/ui-upgrade/roles-*.png`, from a scratch data folder with accounts made by the program itself.
