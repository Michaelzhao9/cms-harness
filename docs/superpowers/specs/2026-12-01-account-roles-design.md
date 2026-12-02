# The back office's accounts: three roles, one managing the next

Decided with the owner on 2026-12-01. This replaces how back-office accounts (the `admins` table: who signs in at
`/admin`) are divided today. It does not touch a surface's own accounts (`members`: the people who sign in to a
surface's pages, managed on that surface's 人员 page), nor API keys.

## What the owner asked for (his words, translated)

- "Only these roles. First, the top admin: may do anything. Second, the admin: as I remember it only cannot do
  backup, download, restore and the like. He can be limited to which surfaces he may change, and in that surface he
  changes whatever he wants. Last, a content admin, we should give it a name: he can only update things, remove
  things and the like, and like the admin is limited to his assigned surfaces."
- "It is managed layer by layer: the top manages admins, admins manage the content ones, and those of one level
  cannot manage each other. The admin should also be able to see operations (运维) and such."
- On whether an admin limited to a surface may write that surface's templates and code although a template can
  read any collection: "Use the second (trust, no isolation), because making someone an admin means trusting them;
  otherwise they would be an editor."
- "Admins may upgrade, I see no problem."
- Editors publish by themselves ("可以自己上线").

## The three roles

| | Top admin 最高管理员 | Admin 管理员 | Editor 编辑 |
| --- | --- | --- | --- |
| Reach | the whole environment, always | the whole environment by default; may be limited to some surfaces | the same |
| Content: add, change, remove, publish | yes | yes, in their surfaces | yes, in their surfaces |
| Templates, code (site files, server functions), structure (collections, views, surfaces' settings) | yes | yes, in their surfaces | no |
| A surface's own people (its 人员 page: members, tags, passwords) | yes | yes, in their surfaces | no |
| Operations 运维 and timers 定时任务 | yes | yes; one limited to surfaces sees only what is of their surfaces | no |
| Environment-wide settings (chat model, web search, skills, notes, name, languages, access/shield, MCP, API keys, chat apps, hooks, services, look, publishing, addresses) and the one-press upgrade with going back | yes | yes, only an admin NOT limited to surfaces | no |
| Managing editors | yes | yes (see below) | no |
| Managing admins; changing an account between admin and editor | yes | no | no |
| Downloading a backup, restoring from one, converting the database | yes | no | no |
| The chat with the AI | yes | yes | yes; the AI acts with the person's own rights, as it does today |
| Their own password | yes | yes | yes |

Names in the interface: 最高管理员 / 管理员 / 编辑 (English: Top admin / Admin / Editor). The word 搭建者 (builder)
goes away from the interface.

## One layer manages the next

- The top admin appoints, stops, removes, resets and sets the surfaces of admins and of editors, and is the only
  one who turns an editor into an admin or back.
- An admin makes editors, stops and removes them, resets their passwords and sets their surfaces. An admin limited
  to surfaces gives only surfaces they have themselves, and cannot give "the whole environment".
- An admin manages only editors whose reach does not go beyond their own: an editor with the whole environment, or
  with a surface the admin does not have, is the top admin's to manage. Such an editor is not shown to that admin.
- Admins do not see other admins and cannot change them. Editors manage nobody and see no list of accounts.
- Nobody changes their own role or reach. The top admin's is never changed here (as today).

## What changes in the code, and what stays

Today (read `src/auth.rs`, `src/reach.rs`, `src/web/settings.rs`, `src/web/session.rs`):

- `admins` has `role` (`builder` or `editor`), `top` (one account) and `ends` (NULL = the whole environment, or a
  JSON list of surface names; the site itself is the empty name).
- `auth::role_scopes`: builder = read, write, structure, publish; editor = read, write, publish.
- `auth::admin_actor` takes `Scope::Structure` away from any admin who has `ends`, whatever their role. The
  reasoning is written there and in `src/reach.rs`'s head comment: a template or a server function can read any
  collection. **This rule is what the owner has now decided against**, for admins.
- Managing accounts is the top account's alone (`settings::not_top`); backup, restore and the database are the top
  account's alone (`if !user.top`); operations, the upgrade and several environment-wide things are for
  `user.role == "builder" && user.whole()`.

Keep the storage as it is: `role = 'builder'` IS the admin, `role = 'editor'` is the editor, `top` and `ends` mean
what they mean. No migration, and existing accounts fall into place by themselves (the owner agreed: builders
become admins, editors stay editors, everyone keeps their surfaces). Change only what the roles may do and what
they are called:

1. **An admin limited to surfaces keeps structure.** Remove the rule in `auth::admin_actor`, for `builder` only
   (an editor has no structure either way). Then make "in their surfaces" true for structure and code, which today
   is unreachable code for a limited account, so expect gaps: site files and functions under their surfaces' folders
   (and, for one whose surfaces include the site, the site's own files), the collections their surfaces use, views
   of those, a surface's settings and people. Work out and write down what happens to a collection a limited admin
   makes before any file uses it (`Reach::of` derives a collection's surface from the files that use it, so a new
   one would vanish from its maker): choose the smallest honest answer and say which in the comment and the
   report. Making or removing a surface itself stays with those who have the whole environment.
   Rewrite the head comment of `src/reach.rs` and the comment on `admin_actor`: they must say that an admin is
   trusted, that reach for an admin is what the back office shows and offers, not a wall around data, and that
   the wall is the editor's role (no templates, no code).
2. **Admins manage editors**, as the section above says. The admins section of Settings (`s-admins`) is for the
   top admin and for admins; what each sees and may do differs. The forms' own checks must hold on the server, not
   only in what the page offers: an admin posting a role of admin, a surface they lack, "whole" when they are
   limited, or the id of an account that is not an editor within their reach, is refused, and an id beyond their
   reach is answered as an account that does not exist.
3. **Operations and timers for limited admins**: visible, and showing only what is of their surfaces. Where a part
   of the operations page is about the whole server (its readings, the shield, the block list), a limited admin
   does not get it. Read how timers belong to accounts or surfaces before deciding what "theirs" means there, and
   say what you decided.
4. **The upgrade and environment-wide settings**: unchanged, already `builder && whole()`; check each one against
   the table and fix any that disagrees.
5. **Backup, restore, database**: unchanged, top only.
6. **Editors**: check against the table that an editor reaches no people page, no operations, no timers, no
   environment-wide setting, no template, function or structure, by address as well as by menu.
7. **Words**: every place the interface, the chat's own instructions (`src/chat.rs`, what the AI is told about who
   it works for), tool errors, the `cms-harness admin <email> [builder|editor]` usage text and the READMEs say
   搭建者 / builder for the role now says 管理员 / admin (the command may keep accepting `builder` and should accept
   `admin`). English lines go in `src/i18n/en.tsv`.

## Not in this work

- Walls between surfaces' data for admins (decided: trust).
- An approval step before an editor's publish (decided: editors publish).
- Anything about a surface's own accounts.
- More roles, or rights picked one by one.
- A wall around each account's AI assistant. The owner raised it the same day ("每一个人的 AI 助理都应该根据账号做完全的
  隔离 想碰都碰不到") and then set it aside ("这个就暂时先不用管了"). What is true today, for when it comes back: a
  conversation is one per login and nobody else's; the AI has the person's own rights and reach; the AI's notes
  are one set for the whole environment; and an admin's AI, like the admin, can write a template that reads any
  collection.

## Tests

- Update the tests that assert a limited admin changes no structure (`tests/reach.rs`, `tests/rules_reach.rs`,
  `tests/admin_reach_settings.rs` and any other the change breaks): a limited admin now does, in their surfaces,
  and still does not outside them.
- New: an admin makes, stops and re-scopes an editor within their reach; cannot give a surface they lack; cannot
  give the whole environment when limited; does not see, and cannot change by id, another admin, the top admin, or
  an editor beyond their reach; cannot turn an editor into an admin. An editor is refused all of it. The top admin
  does all of it.
- New: an editor is refused templates, functions, structure, people pages, operations and timers by address.
- New: a limited admin's operations page shows their surfaces only.
- The whole suite on SQLite in memory, SQLite on file and Postgres, and clippy, as the repository's other work.

## The live site this was decided for

The first site running it has two accounts: #1 is the top admin; #2 is `builder` with `ends = [""]` (the site
only). With this change #2 becomes, with no further setting, an admin of the site alone: content, templates and
structure of the site, and nothing of the two warehouse surfaces. That is what the owner calls "官网的最高管理员".
Deploying there is not part of this work.
