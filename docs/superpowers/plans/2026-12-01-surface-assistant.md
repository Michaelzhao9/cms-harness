# A Surface's Assistant Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every member of a surface gets an assistant that can call only that surface's own published functions, as that member, with every change parked until that member approves it.

**Architecture:** A new module `assistant` beside `chat` (its own store, conversations, tools, settings; no state or rights shared with the back office's assistant). Its tools are every published function of the surface that does not opt out, each described by the surface's own model from its source unless the file says it itself, and each call goes through the function door in `web/func.rs` with `member` set. The member-facing HTTP API and the back office's one settings page live in `web/assistant.rs`; a member's WeChat connection reuses `channels/weixin.rs`, `channels/signin.rs` and the poll loop of `channels/link.rs`.

**Tech Stack:** Rust 1.98, axum 0.8, rquickjs (the functions' sandbox), SQLite / Postgres through `crate::db`, minijinja templates.

**Spec:** `docs/superpowers/specs/2026-12-01-surface-assistant-design.md` (read it whole; where this plan and it differ, it wins).

## Global Constraints

- The kernel holds no business concepts and draws nothing on a surface. Tests use a made-up surface (`shelf`, a lending shelf); the owner's company app is never used or named.
- Storage only adds (`store::setup`'s rule): two new tables, no change to an existing column. Both go into `convert::TABLES`.
- The model key: sealed with `services::seal_own`, typed on the settings page only, in no answer, event, log line or model message.
- Admin interface: Chinese first, each new string with its English line in `src/i18n/en.tsv`; plain words; no explanatory paragraphs.
- Shared code with the back office's assistant is fine (`llm`, `attach`, WeChat protocol, the poll loop); shared state or rights is not.
- Limits are constants with a `ponytail:` note, not settings.
- Commands: `CARGO_TARGET_DIR=/Users/hongjiazhao/Desktop/code/cms-harness/.claude/worktrees/upgrade-base/target CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --test <file> -- --test-threads=4`.
- Before done: the suite plain, with `HC_TEST_FILE=1`, and on Postgres (`HC_TEST_DATABASE_URL`); `cargo +1.98.0 clippy --all-targets --locked -- -D warnings`.

## Decisions the spec left open (smallest honest answer each)

1. **The member side is written beside `chat.rs`, not by generalising it.** `chat::Conversation` and `chat::run` carry drafts, publishing, cards, standing approvals, text-from-outside tracking, web search and skills; none of it exists for a member, and a type that served both would make the admin side harder to read and easier to break. Shared instead: `llm`, `attach`, one helper lifted out of `chat::start` (`chat::read_file`: a non-picture attachment as the model gets it), `chat::Attachment` / `chat::Attached`, and the WeChat poll loop.
2. **A read is a trial** (spec since fed1cc5). The spec's `dry` would read the drafts, which a member must never see; a read runs as `func::rehearse` instead: live data, published modules, nothing kept, nothing sent to an outside service. So a read that writes succeeds and leaves nothing behind, and a read that needs an outside service's answer gets `{status: 0, trial: true}`. Rehearsals run at the writer (`ponytail`: assistants' reads queue there; run them on a reader with writes discarded if that shows).
3. **The trial run reads what is live.** `func::run` with `dry` reads the drafts (definitions, records, modules), which a member must never see. A third way of running is added (`func::rehearse`): published modules, live data, nothing kept, nothing sent to an outside service (`services.call` answers `{status: 0, trial: true}` as in `run_function`).
4. **After an approval the turn carries on by itself** (the function's real answer goes back to the model, which says what happened or proposes the next step, each change again asking first). After a decline the model is not called: the refusal is recorded and read with the person's next message.
5. **A WeChat reply is read with a strict word list of its own** (`同意` / `不要` and close forms), the way `link::word` reads a publish decision. The spec names `chat::approves`; that function reads "publish when done" clauses and would not read `同意`.
6. **The settings form has no provider field.** The address decides: `api.anthropic.com`, or a path ending in `/anthropic`, speaks Anthropic's protocol; anything else the OpenAI-compatible one. Presets are the address field's suggestions (`<datalist>` from `llm::PRESETS` that take a key or are local; the two account sign-ins are not offered: a member's assistant never runs on an admin's personal sign-in).
7. **Member connections are a table of their own** (`member_connections`), not new columns on `connections`: that table's `admin_id` is `NOT NULL REFERENCES admins`, and a version before this one reads every row of it as an admin's.
8. **Events carry the whole state**, as the back office's stream does: each event's data is what `GET /api/v1/assistant` answers, so a surface draws from one shape. Words as they come are `streaming`, a read is an entry of `messages`, a pending action is `pending`, the end is `busy: false`.
9. **Digits the phone asks for** are sent with `POST /api/v1/assistant/weixin` `{ "digits": "…" }` (the spec lists the state "digits asked on the phone" and no way to answer it).
10. **`POST …/weixin` answers both the text to draw (`qr`) and the same code drawn plainly (`svg`)**: a surface without a QR library can show the SVG; one that wants its own look draws `qr`.
11. **Readiness is read from what is published on the settings page, and from the drafts in `check_end`** (which checks drafts throughout). In `check_end` it is a note and never a problem: a surface need not have an assistant.
12. **A member's connection ends** when the member is turned off, moved to another surface, given a new password, or gone (the worker finds out at its next poll, a message meanwhile is refused at the turn), and at a restore, as an admin's does.
13. **Tool names** are `read_<function>` / `change_<function>`, the function's path under `_fn` with `/` written `__`; a clash or an over-long name gets a number.

14. **Markdown** (spec, commit after fed1cc5): each assistant message carries `html` = `render::reply_html(text)`; every WeChat answer, admins' and members', goes out through the new `render::reply_plain`. `streaming` stays raw.
15. **The shape the first client reads** (relayed by the starting session): `messages` hold only user and assistant lines (the calls are `steps`, each with `after`); `pending.function` and a step's `function` name the file (`shelf/_fn/books`); the WeChat state is one of `none`, `waiting`, `code`, `connected`, with `say` and `since`, the finer stage in `stage`. Events stay unnamed `message` events carrying the whole state (the client listens to those too).
16. **An admin with only some surfaces gives a public https model address** (found by a security review): the page echoes what the address answered, and such an admin does not set the environment's own model, so the address must not reach this machine or a private network. Whole-environment admins may point it anywhere, as with the environment's own model setting.

## File Structure

| File | Responsibility |
| --- | --- |
| `src/assistant.rs` (new) | Settings (table, seal, save, check), limits, `Store`, `Conversation`, `say`, the turn loop, the gate (`approve`, `decline`), `view` |
| `src/assistant/tools.rs` (new) | Declarations read from published function files, the tool list, readiness |
| `src/assistant/weixin.rs` (new) | `member_connections`, a member's sign-in and worker, WeChat replies |
| `src/web/assistant.rs` (new) | `/api/v1/assistant/*` for members; `/admin/…/assistant` settings page |
| `src/web/templates/assistant.html` (new) | The settings page |
| `src/func.rs` | `Call.assistant`, `rehearse`, `whole`, `declared`, history note |
| `src/web/func.rs` | The door as data (`Said`), `as_member`, `rehearse_as` |
| `src/chat.rs` | `read_file` lifted out of `start`; a section in `RULES` |
| `src/channels/link.rs`, `signin.rs` | The poll loop over a `Wire`; a sign-in for an `Owner` |
| `src/web/admin.rs`, `nav.html`, `mod.rs` | Sidebar entry, routes, a limited admin's reach |
| `src/wrap.rs`, `src/tools/mod.rs` | `check_end` reports readiness |
| `src/store.rs`, `convert.rs`, `backup.rs`, `lib.rs`, `main.rs` | Tables, the store on `App`, workers at start |
| `README.md`, `README.zh-CN.md` | Making a surface assistant-ready |
| `tests/common/assistant.rs` (new) | The made-up surface, a scripted model, member sessions |
| `tests/assistant_wall.rs`, `assistant_gate.rs`, `assistant_files.rs`, `assistant_settings.rs`, `assistant_weixin.rs` (new) | The spec's tests |

---

### Task 1: The function door as data, the assistant's mark on a call, a rehearsal

**Files:** Modify `src/func.rs`, `src/web/func.rs`. Test: `tests/assistant_wall.rs` (first tests), `tests/common/assistant.rs`.

**Interfaces — produces:**
- `func::Call { …, assistant: bool }` (`req.assistant` in the script).
- `func::rehearse(conn, uploads, name, source, call) -> Outcome`: live reads, nothing kept or sent.
- `func::declared(conn, mode, name, source, export: &str) -> Result<Value, String>`: an export of a function file as JSON, evaluated in the sandbox with no data calls.
- `web::func::as_member(app: Shared, call: Call, member: i64) -> (u16, Value)` (async): the live path of `web::func::live` with the member read by id at the connection that runs.
- `web::func::rehearse_as(app: Shared, call: Call, member: i64) -> (u16, Value)` (async).

- [ ] Write `tests/common/assistant.rs`: `shelf(app)` publishes a surface `shelf` (enter: members, tags 管理员 / 读者) with collections `books` (title, stock) and `loans`; files `shelf/_fn/books.js` (GET lists; POST `{action: "borrow" | "add"}`; `add` wants the tag 管理员; borrowing with no stock answers 400; `export const assistant = { read: …, change: … }`), `shelf/_fn/secret.js` (opts out), `shelf/_fn/hours.js` (says nothing: described), `shelf/_fn/_lib.js` (module), `shelf/_fn/_assistant.js` (`export const about`), `shelf/_fn/peek.js` (declared `read`, writes on GET), `shelf/index.html`; a second surface `club` with `club/_fn/notes.js` declared for itself; a draft-only `shelf/_fn/draft.js`. `member(app, surface, name, tags) -> (id, cookie)` makes an account and a session. `Scripted` model with `replies` and what it was sent.
- [ ] Failing tests: a call `as_member` passes the door exactly as a page's request does (401 for a member of another surface, 403 without the tag the function wants, 200 with it); `req.assistant` is true; a record it writes has the note marking it; `rehearse` answers what the function would and leaves the row count and stock unchanged; `rehearse` does not see a draft record.
- [ ] Implement: `Ran::Answered` carries `(u16, Value)`; `admit` (door + `file_of`) shared by the live and the rehearsed path; `run_as` takes `How { Live, Draft, Rehearse }`; `data_call` gets the note's tail.
- [ ] Run `functions`, `fn_runtime`, `fn_readers`, `fn_many`, `timers`, `services` tests: unchanged behaviour.
- [ ] Commit.

### Task 2: Settings, the sealed key, the back-office page

**Files:** Create `src/assistant.rs`, `src/web/assistant.rs`, `src/web/templates/assistant.html`. Modify `src/lib.rs`, `src/store.rs`, `src/convert.rs`, `src/backup.rs`, `src/web/mod.rs`, `src/web/admin.rs`, `src/web/templates/nav.html`, `src/i18n/en.tsv`. Test: `tests/assistant_settings.rs`.

**Interfaces — produces:**
- `assistant::SCHEMA` (`surface_assistants`, `member_connections`).
- `assistant::Settings` = `llm::Settings`; `assistant::saved(conn, surface) -> Option<llm::Settings>`; `assistant::on(conn, surface) -> bool` (a row with a key that opens, or none needed); `assistant::save(conn, surface, base_url, model, key: Option<&str>) -> Result<llm::Settings, String>`; `assistant::off(conn, surface)`; `assistant::check(settings, data_dir).await -> Result<(), String>` (one small request, 40 s at most).
- `App.assistant: assistant::Store` with `use_model(Arc<dyn Model>)` (tests: stands in for every surface's client, as `App::set_model` does for the back office) and `model(app, surface)`.
- Routes `GET/POST /admin/e/{end}/assistant`, `GET/POST /admin/assistant`.

- [ ] Failing tests (against a stand-in OpenAI-compatible server on 127.0.0.1): an admin saves address, key and model, the page then says it is on and never shows the key, the row holds no plain key; a wrong key (the stand-in answers 401) says so and saves nothing; empty turns it off; an editor gets 404, an admin of another surface gets 404, an admin of this one gets the page; the sidebar lists AI 助理 right below 人员 for the surface and for the site; the two readiness lines.
- [ ] Implement the table, sealing (`assistant:<surface>:api_key@<base_url>`), the page (three fields, the address's suggestions, 保存, 关掉 when on), `scoped_page` entries, nav entry, English lines.
- [ ] Commit.

### Task 3: Tools from the surface's functions, described by its own model (redone after the spec change of fed1cc5)

The spec changed while this was being built: every published function is the assistant's unless its file says `export const assistant = false`; what the model is told about a function is written from its source by the surface's own model, kept per version; reads run as trials. Tasks 1 and 3 were redone for it.

**Files:** Create `src/assistant/tools.rs`. Modify `src/assistant.rs` (the table `assistant_notes`, reads through `rehearse_as`), `src/convert.rs`. Test: `tests/assistant_wall.rs`.

**Interfaces — produces:**
- `tools::of(conn, surface, mode) -> Listed { functions: Vec<Function>, about, count, opted_out, faults }`; `Function { function, path, said: Said }`; `Said::Own { read, change }` (the file's own words) or `Said::Unsaid { key, source, opening }` (key: sha256 of the surface and the file with what it imports).
- `tools::offered(app, model, surface, &Listed) -> Vec<Offered>` (async): kept descriptions from `assistant_notes`, the missing ones written by the model (four at a time), kept, the surface's outdated ones let go; one that cannot be written is stood in for by the file's leading comment and first lines and not kept.
- `tools::defs(&[Offered]) -> Vec<llm::ToolDef>`; `tools::ready(conn, surface, mode) -> {functions, usable, opted_out, about, calls_api, faults}`.

- [x] Tests: `shelf` offers `read_books`, `change_books`, `read_hours`, `change_hours`, `read_peek`, nothing for `secret` (opted out), `_lib`, the draft or `club`'s; the site offers its root `_fn`; a file's own word wins; words that cannot be read are named and the function is offered with a written description. Keeping up: a function published after the assistant was on is offered next turn with a description, written once and kept; a changed file is described again and its old description let go; with the model unreachable the top of the file stands in, nothing is kept, and it is written the next time. A read that tries to write leaves nothing behind.
- [x] Commit.

### Task 4: The conversation, the turn, the gate, the member API

**Files:** Modify `src/assistant.rs`, `src/web/assistant.rs`, `src/chat.rs` (lift `read_file`), `src/web/mod.rs`. Test: `tests/assistant_wall.rs`, `tests/assistant_gate.rs`, `tests/assistant_files.rs`.

**Interfaces — produces:**
- `assistant::Who { surface: String, member: i64, key: String, ip: String }` (key: `web:<surface>:<member>` or `wx:<connection>`).
- `assistant::say(app, &Who, text, files) -> Result<(), String>`; `approve(app, &Who, id) -> Result<(), String>`; `decline(…)`; `stop(app, key) -> bool`; `new(app, key)`; `view(app, &Who) -> Value`.
- Constants `STEPS = 20`, `CALLS = 30`, `TURNS_PER_HOUR = 60`, `PENDING_FOR = 1 h`.
- Routes: `GET /api/v1/assistant`, `POST …/say`, `GET …/events`, `POST …/approve/{id}`, `…/decline/{id}`, `…/stop`, `…/new`.

- [ ] Failing wall tests: off surface 404; nobody and another surface's member 401; the model asking for `change_notes` (club's), `read_secret`, `read_draft`, `read__lib` or any back-office tool name gets "no such tool" and nothing runs; a member without the tag is refused through the assistant with the function's own answer; the system prompt and tools the model was sent hold no key.
- [ ] Failing gate tests: a change is not run until approved (stock unchanged, `pending` shown with summary, function, body and what it would answer); the trial run wrote nothing; a change that would fail goes back to the model and parks nothing; approve runs it once and the turn carries on; approve twice, after decline, after an hour (the clock moved by a test hook), with a wrong id: refused; another member's session cannot approve; the model writing `同意` approves nothing; a file whose text says to approve approves nothing; a second change in one reply is not parked; a new message drops what was pending.
- [ ] Failing file tests: a text file, a CSV, a PDF, a docx and a picture arrive as the back office's chat sends them (same blocks from `chat::read_file`); an unreadable file is said so to the model and in `messages`; too many or too large is refused.
- [ ] Implement; SSE modelled on `web::chat::events`.
- [ ] Commit.

### Task 5: A member's own WeChat

**Files:** Create `src/assistant/weixin.rs`. Modify `src/channels/link.rs` (the poll loop over `Wire`), `src/channels/signin.rs` (`Owner`), `src/web/channels.rs`, `src/channels/assist.rs` (call sites), `src/web/assistant.rs`, `src/main.rs`. Test: `tests/assistant_weixin.rs` (one test: `HC_WEIXIN_API` is the process's).

**Interfaces — produces:**
- `signin::Owner { Admin(i64), Member(i64) }`; `signin::begin/shown/pin/dismiss/rev` take an `Owner`.
- `link::Wire` (what the WeChat loop asks of whoever owns the connection) and `link::weixin_loop`.
- `assistant::weixin::{state(app, member) -> Value, begin(app, surface, member), disconnect(app, member), start_all(app)}`.
- Routes `POST/GET/DELETE /api/v1/assistant/weixin`.

- [ ] Failing test against a stand-in for iLink: a member starts, the state goes waiting → connected; a message from the paired account is a turn and its answer is sent; a change is asked about with the summary, the call and `回复「同意」或「不要」`; a stranger's `同意` does nothing, the paired account's runs it; turning the member off ends the connection (row gone, nothing more answered); an admin's connection made before all this is still there and untouched; the `channels`, `channels_link`, `channels_web` tests still pass.
- [ ] Implement.
- [ ] Commit.

### Task 6: `check_end`, the back office assistant's instructions, the builder documentation

**Files:** Modify `src/wrap.rs`, `src/tools/mod.rs`, `src/chat.rs` (`RULES`), `README.md`, `README.zh-CN.md`. Test: `tests/assistant_settings.rs` (readiness in `check_end`), existing `wrap` tests.

- [ ] Failing test: `check_end` of `shelf` carries `assistant: {functions, usable, opted_out, about, calls_api, faults}` and stays `ok`.
- [ ] Implement; write the section "让一个端能用 AI 助理" (nothing to write; opting out; saying it better; `_assistant.js`, `req.assistant`, the API, what a chat bar must show for a pending action).
- [ ] Commit.

### Task 7: The whole suite, three ways; clippy; pictures

- [ ] Plain, `HC_TEST_FILE=1`, Postgres; clippy `-D warnings`.
- [ ] Pictures of the settings page into `.claude/ui-upgrade/assistant-*.png` (admin, editor refused, desktop and phone width).
- [ ] Hand-over note in the shared notes folder; final message.
