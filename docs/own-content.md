# Content in the system's own database (SQLite, by command)

[中文](own-content.zh-CN.md)

SQLite only. Every line below is what it does today, with the figures as measured.

## How

- `cms-harness move-content <system>` moves a SQLite system's live collections into tables of its own database, a table a collection and a column a field; `--back` moves them back.
- Both are rehearsed first on copies, and the move back reads every live row back equal on both sides before it keeps anything.

## Writes after the move

- From then on every write of live content (a publish, a scheduled one included, a visitor's submit, change or delete, a function's `db.create`, `db.update` and `db.delete`) is committed there first, then in `data.db`, whose copy every page and `db.query` still read; function runs that write records share batches as on a system not moved, a batch committing once there and once in `data.db`, and a run undone is undone on both sides. A batch whose new records all took record numbers set aside there (below) commits on both sides at the same time; any other write, there first.

- A batch looks at the system's log once, at its first run that writes a record, and finds nothing to read when `own_seen` is at the log's last line when the batch began. Its later runs, under the batch's write lock there, write their records there and read back only the log lines their own writes made. A line for another row (a trigger there changing one) sends the next run back to a whole look; while `data.db` holds a row back (below), every run looks.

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
- Rows of a collection's table a function run changes by `sql` are copied in by the run itself, with whatever waits (another program's lines included): before its next `db` call, so `db.get` reads them and `db.create` numbers past them, and before its own database commits, so the next run's `db.create` does too. A run that wrote there also sends its `db` records there in that same transaction: one commit there, then data.db's. Refused, or past its time (and past 2 s), the whole run is undone, `sql` part included; so while the site cannot catch up (above), such a run fails. A run whose `sql` writes only tables that are no collection's copies nothing.
- Such a run copies at the harness's writer: on a reader it is run again there once its `sql` changes a collection's rows (the server then sends that function to the writer first); a run that called a service goes there before any `sql`.
- The other way round is not covered: a `db` write and then `sql` in one run do not see each other, and a row the `sql` adds may take the number of the record the `db` call made, and the run is then refused in the words below.
- A trial (the preview) copies nothing in: there a `db` call does not see what the trial's `sql` wrote.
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

## Between the two commits

- A write committed there first: between the two commits another program sees it there and the site does not yet. A stop between them is caught up at the next start (and after a restore on a running server), a release's files and settings with it: published again as the person who published it, if its drafts have not changed since.
- A batch committed on both sides at the same time: while the two commits run, another program may see its rows there before the site shows them, or the site may show them before they are there. Its runs are answered once both are done.
- Such a batch whose commit there fails while data.db's holds is written there again at once, in a transaction of its own. Should that fail too, its runs are still answered (their records are in `data.db`), and the next look there writes them (every 0.1 s on a site with readers; the server's tick, every 20 s); a record another program changes there before that keeps the other program's change live, and the run's becomes its draft.
- Such a batch stopped between the two commits, the system's database having kept it and `data.db` not: the next start copies it in, as above.
- `data.db` having kept it and the system's database not: `data.db` lists its records (`own_sent`, with the batch's number, which the system's database has in `_hc_batch` when it kept the batch). Until the next start another program does not see them there, its new rows there take numbers past theirs, and it may change a record the batch changed. The next start, before it serves, writes the batch there under its own record numbers and copies in what the other program wrote meanwhile; on a record both changed the other program's change stays live and the batch's becomes the record's draft.
- After such a stop, start this build or a later one: an earlier one does not read the list, leaves those records out of the system's database, and may miss what another program changed there after the stop.

## Record numbers set aside

- Each time the harness writes there it sets every collection table's next number (`sqlite_sequence`) 1,000 past the highest record number `data.db` has given; within a batch, again only once fewer than 500 of those are left. A batch whose new records all took numbers up to the one there when it began commits on both sides at the same time: another program's rows there cannot take those numbers, even if the commit there is lost. Any other batch commits there first: one with more new records than that leaves room for, and the first after another program added a row there or a function's `sql` wrote there.
- So another program's next row there skips up to 1,000 numbers, and the harness's records made after it take numbers past it. A record made in the admin takes the next number, as before, and so does a row a function's `sql` adds: a statement that writes, at the harness's writer, first gives the numbers set aside back while no other program has taken one.
- A row another program numbers itself (an `INSERT` that names its id) within those numbers is not kept from them: should it take the number of a record whose commit there was lost (above), the next start keeps the other program's row under that number.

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
- The only surface of a system takes the system's whole back end with it (its own database and `_server/`), whether either system keeps its content in its own database or not:
  - Neither does: the file goes whole, as before, its log written into it first (`PRAGMA wal_checkpoint(TRUNCATE)`). Refused when that cannot be done, as another program reads an older state of the file while a write since is in the log only (`系统自己的数据还有改动没写进文件（还有连接开着它）`).
  - Either does: the back end's tables, with their rows and their next ids, then its indexes, triggers and views in the order they were made, are copied into the other system's database in the move's transaction there, with the lines of `_hc_migrations` and of `_hc_history` (numbered on after the other's own, with what each undoes), and taken out of this one. The content goes as its collections, as above. Rows are copied by their columns: a table without an `INTEGER PRIMARY KEY` gets its rows numbered anew there, and a generated column is made again.
  - Into a new system (`new_title`) from a system whose content is in its own database, the new system keeps its content in its own database too, so the back end finds its tables there as before.
- Refused whole, nothing of the move on either side, in words that say why:
  - rows held back of a collection that goes, into a system whose content is in `data.db` (`…有 1 条跟着走的记录没有放到网站上（集合 tasks 的记录 …）：要去的系统“staff”的内容在 harness 这里，那几行到那边没有地方放。先在那边改好或者删掉，再挪`);
  - anything not the harness's on a table that goes, or naming it (`…跟着走的集合的表上有系统自己的后端建的东西：index own_task_titles（tasks）。它们是那个系统的迁移建的，跟着系统留下：先写一个迁移在那边去掉它们，再挪`);
  - a table of the other system's own named as a collection that comes (`要去的系统自己的数据库里已经有一张叫 tasks 的表，和跟着走的集合同名…`), or an id both have (`编号 … 在两个系统里都有…`);
  - a whole back end into a system that has data of its own (`要去的系统“staff”也有自己的数据（app.db 里的表），两份合不到一起：挪进一个新系统（new_title 写它的标题）。`); a system whose content is in its own database, with only its collections there, has none;
  - a whole back end of a system whose content is in its own database into an existing system whose content is in `data.db` (`系统“shop”的内容在它自己的数据库里，后端（app.db 和 _server/）要整个跟着端“x”走，到了那边还是在自己的数据库里找内容；要去的系统“lab”的内容在 harness 这里。先把那边的内容搬进它自己的数据库（cms-harness move-content lab），再挪；或者挪进一个新系统（new_title 写它的标题）。`);
  - something of the back end's that names a collection that stays (`后端要整个跟着走，可它在系统自己的数据库里建的东西用到留下的集合：…。到了那边找不到那些表：先写一个迁移在这边去掉它们，或者让那些集合也跟着这个端走，再挪`);
  - a virtual table of the back end's (`后端在系统自己的数据库里有一张虚拟表 …（全文搜索之类）：这样的表跟着后端搬到另一个数据库里，还没有做`), or a name the other system's database has already (`要去的系统自己的数据库里已经有叫 … 的表或者索引，和后端建的同名：先在一边改掉名字，再挪`);
  - another program writing there between the catch-up and the move (`系统“site”自己的数据库刚刚又被别的程序写过，再挪一次`);
  - a surface whose last move a start could not put right, its mark still in the ledger (`端“b”上一次挪停在了一半，启动时还没能理好（服务器日志里说了为什么）：先把那里说的问题解决，重启一次，再挪。`).
- A row held back keeps its owner when the owner's account goes with the surface. One whose owner stays behind is nobody's there, as a record's is (the number would be another account's in the other system), and is counted in the move's `owners_cleared`.
- A collection that was deleted, its definition put back as a draft, goes with the surface that shows it: its table, which the system's database keeps after the delete as `data.db` keeps its records, goes as it is, and when it is published there the table has the drafts.
- Every move, whatever keeps its content where, is under a mark in the ledger (`site_settings`, `end_move:<surface>`, with a token of its own) written before anything moves, and each system's `data.db` transaction writes the token (`end_moved:<surface>`, one line per surface ever moved, written again by its next move). A system made for the move is marked before it is made. The mark also keeps the files the move copied into the other system, and, when the back end's tables are copied, a SHA-256 of their rows as they went. Four commits when either keeps its content in its own database: the other system's database, its `data.db`, this system's `data.db`, this system's database; with neither, the two `data.db` commits, the file moved before them.
- At the next start, before any catch-up, a mark left by a stop puts the move right, so the surface and its back end are whole in one system:
  - the other system's `data.db` has the token: the move is finished; this system's `data.db` gives up what went unless it has the token too, and this system's database gives up what of the back end is in both, as it is in both;
  - it does not: the move is undone; the other system's database gives up what came (what is in both), the file goes back if it moved, the files the move copied are taken out of the other system, and a system made for the move is taken out again.
  - Then, as before, each side's database gives up the tables of collections its `data.db` does not have; one another program wrote to since stays with its rows as a table of the system's own (no line in `_collections`, no trigger of the harness's), said in the server's log; from then on it counts as the system's own data. A back end whose tables' rows are not as the move copied them (another program wrote there after the stop) is kept whole on the side that would give it up, nothing of it taken out, said in the server's log; the back end is then in both systems, and which to keep is the owner's choice.
  - Tested with a process of its own stopped at each point between the commits: both `data.db` commits, each side of the other system's `data.db` commit with the file moved, each side of it with the back end copied between two systems whose content is in their own database, from a system whose content is in `data.db` into one whose content is not, and into a system made for it (and right after that system was made), a row held back going with a move stopped between the two `data.db` commits, and another program writing to the source's back end after a stop that finishes the move and after one that undoes it. The file's refusal is tested with one connection reading and another having written.
- The last commit failing does not undo the move: the surface has moved, and what went is taken out of this system's database at once, or at the next start. This system's `data.db` commit failing is put right the same way.

## Taken out

- `cms-harness take-out <system>` takes a moved system out whole. Its own database goes out as `data/app.db`, with the collections in it as the tables they are, and there is no `data/collections.db`: the content goes out once.
- It is taken while the server runs, the system's writer held meanwhile. What other programs wrote there before it is copied in first; the content then comes from one copy of the system's database taken in one go, so a commit another program makes meanwhile is in it whole or not at all.
- Nothing of the harness goes with it: `_hc_changes`, `_hc_releases`, `_hc_batch`, `_hc_history`, `_hc_migrations` and every `_hc_` trigger are dropped from the copy, and `_collections` is a plain table there.
- The collection tables keep every column, `_owner`, `_slug`, `_version`, `_submitted_at`, `_updated_at`, `_i18n` and `_page` included. Times are written as in every take-out (`2026-12-05T10:00:00Z`), a link only the harness understood (`/_r/<id>`) becomes the record's page, and the indexes and triggers the system's migrations put on those tables are kept.
- `_ids` holds the next record number, and each table's own numbering (`sqlite_sequence`) starts past it, so a row another program adds never takes a record's number.
- Without the harness's triggers, a row written with `sql` or by another program gets no `_updated_at` and no new `_version`. `standalone/server.mjs`'s `db.create` and `db.update` still set them, and number past what such a row took.

## Measured

- Measured on a Mac (release build, `data.db` flushed with F_FULLFSYNC, the system's database with a plain fsync), function runs that create one record, three rounds of 3 s at 1, 4 and 16 runs at once: moved 114 to 175, 613 to 644 and 2,181 to 2,290 runs a second, against 164 to 218, 650 to 676 and 2,173 to 2,318 not moved. Before runs that write records shared batches, on the same Mac the same day: moved 140 to 147, 150 to 160 and 144 to 154; not moved 156 to 160, 584 to 633 and 2,119 to 2,145.
- With batches committed on both sides at the same time (same Mac, same way but three rounds of 8 s, the day after): moved 151 to 156, 559 to 573 and 2,036 to 2,051 runs a second, against 156 to 165, 580 to 589 and 2,048 to 2,109 not moved. A batch's commit took 4.89 to 5.07 ms, of which `data.db`'s 4.77 to 5.01 ms and the system's database's 0.19 to 0.44 ms at the same time (`HC_OWNCOLL_TIMING=1`). At 1 run at once (`HC_OWNCOLL_TIMING=200`, five windows of 200 batches of one run each) a batch spent 0.65 to 0.70 ms on its run, 0.19 to 0.21 ms exchanging there, 0.04 to 0.05 ms beginning there and 0.03 ms listing it, then 4.85 to 4.96 ms committing: `data.db`'s 4.72 to 4.81 ms, the system's database's 0.38 to 0.52 ms at the same time. Beginning, exchanging and listing, about 0.27 ms, are what a run not moved does not do.
- On this Mac the system's database's flush (a plain fsync) costs little beside data.db's (F_FULLFSYNC), so the two at the same time buy little here. On a Linux server, both databases flushed alike: one commit took 2.15 ms (median), two one after the other 2.95 ms, two at the same time 0.89 to 0.92 ms; there, with batches committed there first, function runs that create one record at 1, 4 and 16 at once: moved 133 to 142, 373 to 406 and 610 to 663 runs a second (median 6.8 to 7.3, 9.5 to 10.4 and 23.1 to 24.9 ms; 99th percentile at 16, 44.6 and 49.6 ms), not moved 211 to 238, 613 to 640 and 1,083 to 1,095. With batches committed on both sides at the same time (9ce0e1a): moved 197 to 220, 517 to 536 and 778 to 805 runs a second, not moved 201 to 234, 563 to 643 and 1,028 to 1,095; a batch spent 0.20 to 0.22 ms exchanging there at 1 at once (its commit 2.57 to 2.66 ms), 0.74 to 0.79 ms at 4, and at 16 (9.2 runs a batch) 1.97 ms of the 7.62 ms from its start to its commit, which took 3.39 ms.
- A batch's exchange there, cut down (the same Mac, release build, `HC_OWNCOLL_TIMING=200`, µs a run at 1, 4 and 16 at once, the mean of two runs of each, one build with each cut switched on in turn while other work on the machine came and went): every pass whole 144, 96 and 47; the numbers set aside again only once fewer than half are left 130, 83 and 44; the batch's token read at its start 116, 73 and 40; the definitions read once a batch 98, 51 and 34; a batch's later runs only writing their records there (quick passes) 108, 49 and 23. With data.db's statements prepared once and a collection's write statement made once a batch as well, against all of it off, in the runs the other work left alone: 16 to 18 against 37 to 58 at 16 at once, 24 to 43 against 58 to 103 at 4; at 1 the runs varied too much to tell (80 against 44 to 98). By the code, a batch's later run now runs 2 statements there and 4 in `data.db` (7 and 12 before), its first 3 and 12 (9 and 14). What is left of a later run is mostly the write there itself (its row and the log's triggers), reading the record here and emptying the outbox.
- A new draft: about 5 ms not moved, 5.6 to 6.0 ms moved (same Mac, the build of the batches at the same time).
- A definition published on a collection of 100,000 live records (same Mac, release build, each on a fresh site), not moved against moved: a field added 0.12 s against 0.40 s; a field added with a default (every record converted) 5.56 s against 5.93 s; a text field made rich text 1.09 s against 1.34 s. Moved, every row there is written again in the release's transaction there, and another program's writes wait for it.
- A surface whose collection holds 100,000 live records moved into another system (same Mac, release build, the backups of both systems before it included, two runs): about 2.9 s with both systems' content in `data.db`, 3.0 s from a system whose content is in its own database, 3.5 s into one, 3.5 to 3.6 s between two. Into one, every row is written there in the move's transaction; another program's writes wait for it on both sides.
- The only surface of a system moved with its whole back end, its collection holding 100,000 live records and a table of its back end's 100,000 rows (same Mac, release build, the backups before it included, two runs, nothing else measuring on the Mac): 3.0 and 4.7 s with neither system keeping its content in its own database (the file moved); 3.8 and 3.9 s from one that does into a new system; 3.8 and 4.0 s into one that does too; 3.6 and 3.9 s from one that does not into one that does. The surface moves of the line above, measured again the same day with the mark and the token: 2.9 and 3.1 s, 3.1 and 3.1 s, 3.5 and 3.6 s, 3.7 and 3.8 s.
- The command moved 100,000 live records in about 2 s, a visitor's write meanwhile waiting at most 0.5 s; 1,000,000 in 11 s, one write waiting 4.95 s, close to the 5 s after which it is refused.
