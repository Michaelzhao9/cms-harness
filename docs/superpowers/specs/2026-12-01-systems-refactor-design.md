# The harness as a container of systems

Decided with the owner on 2026-12-01, in one long conversation; his words are quoted where they settle something.
This replaces the idea of a "surface" (端) as it stands in the code today. It is a large refactor, done in phases
(at the end); each phase leaves a working, tested harness.

## Why

"harness 如果这样做后目的是什么呢，是为了最大化的 ai 灵活性 以及现在后端维护的困难和上手的难度" — the most freedom for
the AI, and an end to how hard a back end is to maintain and to learn.

"我觉得我们之前做错了": today one environment-wide database holds every surface's data, and the harness offers fixed
building blocks (collections with typed fields, records, rules, generated record pages, the content API) that every
site must be made of.

## The words

- **系统 (system)**: one body of data with its back end. "一个端应该算是一个数据库的感觉。比如老师学生系统 这算是一个端
  往下拓展两个前端" — the owner first called it 端 and accepted the name 系统 for it.
- **端 (front end)**: one face of a system: its pages. 老师学生系统 has 老师端 and 学生端. A system may have one 端
  with many roles in it ("xinghe 角色多 全都堆积在一个端里") or several 端 each for some roles.
- **harness**: the house, the environment that holds systems ("端依旧是一个房子或者一个环境"), with one back office and
  one AI over all of them.

The 星河 site is two systems: 官网 (dynamic: news, products, members are kept up to date) and 员工管理系统 (orders,
stock, loans, staff; live today as 星河公司管理).

## The principles

1. **A system's data is its own.** Each system has its own database; nothing of one system lives in another's or in
   the harness's. With SQLite that is one file per system, so one busy system never makes another wait.
2. **The harness keeps a small ledger of its own**, always SQLite: back-office admins and their sessions and roles,
   API keys, sealed model keys, the list of systems and where their data is, the shield and upgrade state, notes and
   skills, the record of who changed what. It must stay apart so a system taken out never carries any of it.
3. **The front end is never changed to fit the harness.** "通过 ai 来改变 harness 内部的接口来适应前端的 … 这个容器可以
   直接把不认识的东西放进来 然后直接自动适配". When a front end comes in (someone else's or ours), the AI reads what it
   asks of a back end (addresses, what it sends, what it expects back, how it signs in) and grows, inside the
   harness, the back end that answers exactly that. Today's wrap does the opposite (it rewrites the front end's
   addresses and calls); that is reversed.
4. **No fixed building blocks.** "harness 就不需要提供积木了 … 接口是边做边有". The AI decides each system's tables and
   its interfaces as the system needs them. What the harness provides is the container and the walls, not the shape.
5. **The adapting happens in each system's own layer, not in the harness itself.** Each system has its back-end code
   and tables; the harness's own code is the same for all and upgrades the same way (the owner's image: a symbiote
   takes each host's shape, its own body stays one). A system adapted wrongly harms only itself.
6. **A system can be taken out.** "它还是独立的，一个完全独立的网页 别人给他单独配一个后端跟我们没关系了". What leaves is
   its front-end files and its data, with a written **interface description** (every back-end call its pages make
   and the shape of each answer), kept up to date by the harness as the system changes. The harness owes it no
   runner. So a front end only ever talks to its back end through plain, written-down calls.
7. **Everything a person or the AI changes is written into the system's own files.** A by-hand edit in the preview,
   a one-off layout of one news item, a new page: all become ordinary front-end code and data of that system at
   publish, never a harness-only overlay. (Today's by-hand style edits, `src/canvas.rs`, are kept apart in
   `setting:canvas` and applied at render: that must change.)
8. **The walls stay in the kernel.** "No building blocks" is not "no walls": a system's back-end code runs sandboxed
   and reaches only its own database; who may do what, keys, and approval before an AI's change stay the harness's.

## The back office

- The sidebar is ordered by system; under each: its 端, its data, its 人员, its AI 助理, its settings.
- **Forms are made by the AI from the original pages.** "假如一个界面就全是文字 那么就算是一个表单 他可能也是最简单的那种".
  A list of like things (news) becomes a table with fields; a page of text becomes a few text blocks. The AI writes,
  beside each table, a plain description the back office draws its forms from, so editing by hand still needs no
  learning (`manual-editing-zero-learning`).
- **Accounts belong to the system**, each person with roles; each 端 decides which roles come in ("我觉得是系统吧").
  Settled 2026-12-01: in a system with one list of people (every new one), the roles, the people page and what
  they are called are the system's, set once (`set_people`); an 端 keeps only its door (`enter`), sign-up, its
  look and its own assistant. The test: "if the system got one more 端, would it want the same one?" yes → system.
  System `site` from before, and an 端 moved out into a system of its own, keep each 端's people as they were.
- **The sidebar's foot** (settled 2026-12-01): above the rule, what the system shown runs on (its people, media,
  releases, timers); below it, what the whole server runs on (operations, settings).
- Back-office admins and their three roles (top admin, admin, editor) stay the harness's, over systems instead of
  surfaces.

## The preview

"我们应该会有一个非常牛的预览面板。比如我可以直接在预览当中新建一个界面 可以直接在预览写内容 添加图片 改改写写". The preview
is the main workplace; forms are the second way in.

- Make a new page in the preview; it **starts in the system's own look** (header, footer, fonts and colours of its
  other pages) with an empty middle ("第一种是正确的").
- Write in place, add pictures by dragging or pasting, move, resize, recolour, delete; say a sentence for the AI to
  change it.
- Editing one record changes **that record only** by default; the AI asks when it is unclear whether all of its
  kind should change; what was deliberately changed on one record stays when the shared format changes later.
- **By-hand edits are published by the harness itself, without the AI** (deterministic, free, works with no model
  connected). The AI is for what is said in words, changes of structure, phone layouts a free layout does not fit,
  and taking in a new front end.
- Whatever cannot be changed is only what is not the system's: the inside of embedded third-party things (maps,
  video players, payment pages) and words baked into a picture. A front end brought only as minified build output is
  changeable but unreliable: ask for its source.

## Databases

- The harness's ledger: always SQLite.
- Each system chooses SQLite (default) or Postgres, and is converted on its own ("现在来说 harness 用 sqlite 就正合适了吧
  因为每一个系统的数据库是不同的 解耦了"). On Postgres, systems are separate databases (or schemas) of one service.
  This replaces "SQLite or Postgres for the whole environment".

## What stays as it is

The harness's own layer: admins and roles, the shield, the operations page, the one-press upgrade, model settings,
the WeChat protocol code, the chat with the admin's assistant (with new tools), backups (now of the ledger and of
each system).

## Size

The owner expects "10 万到 20 万行左右" and asked for "一个很强大的系统". Lines are not a goal; the capabilities above
cost about that: a Figma-grade preview editor, a strong back office over free-form data, the AI layer that takes in
front ends and checks its own work, many systems each with history, backup, take-in and take-out, and tests.

## Not decided yet (to settle before the phase that needs it)

- **Drafts and publishing** when the AI changes front-end code, back-end code and the shape of tables together: how
  it is tried in a draft, published as one, and taken back. (Proposed next; hardest part.)
- How data is shared between two systems (a bridge passing named values), and when.
- The AI's own tools for building a system (they replace `create_collection` and the like), and what outside agents
  get over MCP.
- How the existing environment (星河: one database for both) is moved, without stopping the live site.

## Phases

Each phase ends with the whole suite passing three ways and clippy clean, and nothing deployed.

1. **Systems as containers.** The ledger split from system data; one database per system; a system's 端, accounts,
   files, uploads, search, timers, hooks and services belong to it; requests are routed to their system; the back
   office is ordered by system. Today's building blocks keep working *inside* each system, so every site that works
   now still works. An existing environment is converted (each surface group becomes a system).
2. **Free back ends.** A system's back-end code answers any address its front end asks for; its tables are made by
   the AI; the interface description is kept; drafts and publishing redesigned for code plus table changes; the AI's
   new tools.
3. **Taking in and taking out.** Wrap reversed (front end untouched, back end grown to fit); a system taken out with
   its files, data and interface description.
4. **The preview.** New pages in the preview, writing and pictures in place, one-off layouts, by-hand edits written
   into the system's files at publish, phone layouts.
5. **The old blocks go.** Collections, records, rules, generated record pages and the content API removed once
   nothing uses them; the AI forms over free tables complete; a member's own AI assistant (built for surfaces on
   2026-12-01 and merged before the refactor) moved from surfaces to systems.
