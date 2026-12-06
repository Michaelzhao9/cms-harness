# Content in the system's own database (SQLite, by command)

[中文](own-content.zh-CN.md)

SQLite only. Every line below is what it does today, with the figures as measured.

## How

- `cms-harness move-content <system>` moves a SQLite system's live collections into tables of its own database, a table a collection and a column a field; `--back` moves them back.
- Both are rehearsed first on copies, and the move back reads every live row back equal on both sides before it keeps anything.

## Writes after the move

- From then on every write of live content (a publish, a scheduled one included, a visitor's submit, change or delete, a function's `db.create`, `db.update` and `db.delete`) is committed there first, then in `data.db`, whose copy every page and `db.query` still read; a function run that writes a record runs alone, never in a batch with others.

## Other programs writing those rows

- Other programs may write those rows too (a script's `sql`, the `sqlite3` tool): each change is logged there (`_hc_changes`) and is live here within 0.1 s, and a write here to a record changed there meanwhile is refused once while the change is copied in.
- The log keeps one line for each record ever written there, deleted ones included, and is never trimmed.

## Catching up with another program's changes

- A change is copied in about 77 µs (measured on a Mac): a write here copies at most 5,000 itself; with more waiting it is refused at once (503; a scheduled release stays waiting and is tried again at the server's next tick, every 20 s, with no word), and the server's own catch-up copies them all in the background, with no time limit (about 77 s for 1,000,000 changes; a start catches up the same way, before it serves).
- It holds about 20 MB of memory per 100,000 changes above the server's own (measured on a Mac, the server's process alone: 25 to 35 MB at a start with nothing to catch up, 43 MB with 100,000 changes, 237 MB with 1,000,000): on a machine short of that, have the other program write in smaller pieces while the server runs, so that no catch-up, a start's included, has that many to copy at once.
- While it runs it holds the harness's writer and the write lock there: the harness's writes wait, with no answer, until it ends (none is refused); a function's `sql` write there waits only until its run's time ends, then fails; other programs' writes there fail after their own busy timeout; the server's tick waits, and every system's scheduled releases with it.
- A catch-up that fails (a table renamed there, say) is tried again at every look, whole and with no pause (every 0.1 s on a site with readers), until one goes through; why, and when, is on the publish page meanwhile.

## A release's migration, a function's `sql`

- A release's migration that changes rows of a collection's table counts as any other program's change: a release that also publishes records is refused when the migration touched one of them or more than 5,000 rows; the refusal says so, after the conflict's own words when it touched one of them (a scheduled one fails, once).
- The check before a publish does not foresee that refusal, nor a conflict: it does not look there.
- Publish the migration alone first, then the records once the site has caught up with its rows (a draft of a record the migration changed is written again over the live values first, as the publish asks).
- After a migration published alone the site shows those rows as before until the next catch-up: the next read, or the server's tick within 20 s.
- A function run that wrote by `sql` and then writes a record copies in whatever waits itself, another program's lines included, within its own time; with more than its time allows, it fails and keeps its `sql` part.
- A record one run writes both by `sql` and by `db` is refused, in words that say so: one way per record in a run.

## Rows held back

- A row there that a function's write could not be (a value its field does not take, a relation to no live record, a slug in use, an id a draft here holds) is not made live: it is held, listed with why on the publish page, keeps its id from records made here, and goes live once put right there; a write here to its record is refused, saying why.
- A field such a row leaves out gets its default, rich text is cleaned as any write's is, and what that changed is written back there.
- A row deleted there leaves the site even while something here points at it; the pointer then names nothing, and the next release that touches the pointing record is refused and names both.
- Not watched: a unique index another program adds by hand (the tables' structure, indexes included, is the harness's while the content is there).
- Two new rows there that point at each other are both held for good: add one first.
- A row new here with an id above 2^52 is held (half of what a script holds exactly, 2^53 - 1, so that one row near the top cannot push the next ids past that), and SQLite then numbers that table's later rows above it until its `sqlite_sequence` is set back there; a record made here keeps taking what changes there, whatever its id.

## The move and the move back

- While the command moves the content, writes wait for it and may be refused (503): run it at a quiet time.
- Each way has 60 s: on a Mac about 5,000,000 live rows for the move (1,000,000 took 11 to 12 s) and about 7,000,000 for the move back (8 s), which first copies in what other programs wrote there; past that it stops, in words of its own.
- Both hold a collection's rows from both sides in memory at once: about 0.4 GB per 100,000 rows moved (the command's own process: 0.4 GB for 100,000 rows, 3.8 GB for 1,000,000); where memory is smaller, that is the limit first.
- Move a system far behind back after the running server has caught up.

## A stop between the two commits

- A stop between the two commits is caught up at the next start (and after a restore on a running server), a release's files and settings with it: published again as the person who published it, if its drafts have not changed since.

## A collection's definition

- A collection's definition publishes as it does with the content in `data.db`, and the table there follows it in the same release, committed there first: a new collection gets its table (its indexes, its log's triggers, its line in `_collections`); a changed one's table is changed in place (`ALTER TABLE`) with every row: a field added is a column added, a field taken away a column dropped, a field whose type there changes a column made again with its values, and the indexes and triggers are made again to match.
- The rows there are written as the release converts the records, by the same rules as in `data.db`. A field taken away keeps its values in the harness's copy of each record, as anywhere, and they come back with the field; there they go with the column. A rename is a field taken away and one added: the harness has no rename.
- A row held back there is left as it was and looked at again under the new definition: one the definition now lets in goes live with the release; one still held is not written over.
- A change another program made there that the site has not caught up with yet is copied in first and converted with the rest.
- Refused whole, nothing of the move on either side, in words that say why: a new collection named as a table the system already has there; a unique field whose values repeat there, rows held back included; a field taken away, or whose type there changes, that another program's index, trigger or view on the table uses (in SQLite's words). Otherwise what another program made on a table (an index, a trigger, a view) stays.
- A collection deleted keeps its table, its rows and its line in `_collections` there, as the harness keeps a deleted collection's records: another program may go on writing it, and restored the collection comes back with every row, those written meanwhile too.
- A column added, or made again for a type that changes there, goes last in the table: another program that writes or reads by position (`INSERT ... VALUES` with no column names, `SELECT *` read by place) sees the new order.
- A deleted collection's name stays taken, as with the content in `data.db`: restored, it changes like any other.
- The check before a publish does not look there: these refusals come only at the publish.
- A release stopped between its two commits is finished at the next start as any other, each value converted once.

## Not while the content is there

- While the content is there, a migration may not change a collection's table (the table follows the definition), and `_collections` refuses every write but a release's.

## A surface moved in or out

- `move_end` moves a surface between two systems when either or both keep their content in their own database. The collections that go with the surface leave the one's database (each table with what is on it, its line in `_collections`, its lines in the log, the rows held back of it) and become tables of the other's: every live record, the rows held back too (held there as they were), the indexes, the log's triggers, the next id past every id the other system has given, and its line in `_collections`. Into a system whose content is in `data.db`, they arrive as its records.
- The collections that stay are not made again: their tables, their rows, and what the system's migrations put on them (an index, a trigger, a view) stay as they are.
- Before the move each side catches up with its own database, as at every write (the system's database committed first), so the move's own transaction there holds the move alone. A move refused after that keeps the catch-up, as any catch-up is kept.
- From then to its last commit the move holds each of those databases for writing: another program's writes there wait for it, or are refused by their own timeout.
- A moved system's own data, for the rule that a back end goes whole with a system's only surface, is what it has beyond the collections: `_collections` and the tables it names are not counted.
- Refused whole, nothing of the move on either side, in words that say why:
  - rows held back of a collection that goes, into a system whose content is in `data.db` (`…有 1 条跟着走的记录没有放到网站上（集合 tasks 的记录 …）：要去的系统“staff”的内容在 harness 这里，那几行到那边没有地方放。先在那边改好或者删掉，再挪`);
  - anything not the harness's on a table that goes, or naming it (`…跟着走的集合的表上有系统自己的后端建的东西：index own_task_titles（tasks）。它们是那个系统的迁移建的，跟着系统留下：先写一个迁移在那边去掉它们，再挪`);
  - a table of the other system's own named as a collection that comes (`要去的系统自己的数据库里已经有一张叫 tasks 的表，和跟着走的集合同名…`), or an id both have (`编号 … 在两个系统里都有…`);
  - a whole back end into a system whose content is in its own database (`要去的系统“staff”的内容在它自己的数据库（app.db）里，系统“shop”的后端要带着它自己的 app.db 整个过去，两份合不到一起：挪进一个新系统（new_title 写它的标题）。`);
  - another program writing there between the catch-up and the move (`系统“site”自己的数据库刚刚又被别的程序写过，再挪一次`).
- Not built: the only surface of a system whose content is in its own database, taking the system's whole back end with it, is refused (`…端“x”是它唯一的端，后端（app.db 和 _server/）要整个跟着走：这样挪还没有做。`).
- Four commits: the other system's database, its `data.db`, this system's `data.db`, this system's database, under a mark in the ledger (`site_settings`, `end_move:<surface>`). A stop after the first leaves tables in the other system's database whose collections its `data.db` does not have; one after the third, tables in this system's that its `data.db` no longer has. The next start takes them away before any catch-up. One another program wrote to since stays with its rows as a table of the system's own (no line in `_collections`, no trigger of the harness's), said in the server's log; from then on it counts as the system's own data.
- The last commit failing does not undo the move: the surface has moved, and its tables are taken out of this system's database at once, or at the next start.
- A stop between the two `data.db` commits leaves the surface in both systems, as for any move; when collections went with it, the next start says so in the server's log. The backups taken before the move hold both as they were.

## Taken out

- `cms-harness take-out <system>` takes a moved system out whole. Its own database goes out as `data/app.db`, with the collections in it as the tables they are, and there is no `data/collections.db`: the content goes out once.
- It is taken while the server runs, the system's writer held meanwhile. What other programs wrote there before it is copied in first; the content then comes from one copy of the system's database taken in one go, so a commit another program makes meanwhile is in it whole or not at all.
- Nothing of the harness goes with it: `_hc_changes`, `_hc_releases`, `_hc_history`, `_hc_migrations` and every `_hc_` trigger are dropped from the copy, and `_collections` is a plain table there.
- The collection tables keep every column, `_owner`, `_slug`, `_version`, `_submitted_at`, `_updated_at`, `_i18n` and `_page` included. Times are written as in every take-out (`2026-12-05T10:00:00Z`), a link only the harness understood (`/_r/<id>`) becomes the record's page, and the indexes and triggers the system's migrations put on those tables are kept.
- `_ids` holds the next record number, and each table's own numbering (`sqlite_sequence`) starts past it, so a row another program adds never takes a record's number.
- Without the harness's triggers, a row written with `sql` or by another program gets no `_updated_at` and no new `_version`. `standalone/server.mjs`'s `db.create` and `db.update` still set them, and number past what such a row took.

## Measured

- Measured on a Mac (release build, `data.db` flushed with F_FULLFSYNC, the system's database with a plain fsync), function runs that create one record, moved against not moved: about 200 runs a second however many come at once (1, 4 or 16), against about 235, 770 and 2,550 not moved: on a moved system a run that writes a record never shares a commit, and each waits for both files to be flushed.
- A new draft costs the same on both (about 4 ms).
- A definition published on a collection of 100,000 live records (same Mac, release build, each on a fresh site), not moved against moved: a field added 0.12 s against 0.40 s; a field added with a default (every record converted) 5.56 s against 5.93 s; a text field made rich text 1.09 s against 1.34 s. Moved, every row there is written again in the release's transaction there, and another program's writes wait for it.
- A surface whose collection holds 100,000 live records moved into another system (same Mac, release build, the backups of both systems before it included, two runs): about 2.9 s with both systems' content in `data.db`, 3.0 s from a system whose content is in its own database, 3.5 s into one, 3.5 to 3.6 s between two. Into one, every row is written there in the move's transaction; another program's writes wait for it on both sides.
- The command moved 100,000 live records in about 2 s, a visitor's write meanwhile waiting at most 0.5 s; 1,000,000 in 11 s, one write waiting 4.95 s, close to the 5 s after which it is refused.
