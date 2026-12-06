# Content in the system's own database (SQLite, by command)

[中文](own-content.zh-CN.md)

SQLite only. Every line below is what it does today, with the figures as measured.

## How

- `cms-harness move-content <system>` moves a SQLite system's live collections into tables of its own database, a table a collection and a column a field; `--back` moves them back.
- Both are rehearsed first on copies, and the move back reads every live row back equal on both sides before it keeps anything.

## Writes after the move

- From then on every write of live content (a publish, a scheduled one included, a visitor's submit, change or delete, a function's `db.create`, `db.update` and `db.delete`) is committed there first, then in `data.db`, whose copy every page and `db.query` still read; function runs that write records share batches as on a system not moved: a batch commits once there, then once in `data.db`, and a run undone is undone on both sides.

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

## A stop between the two commits

- A stop between the two commits is caught up at the next start (and after a restore on a running server), a release's files and settings with it: published again as the person who published it, if its drafts have not changed since.

## A collection's definition

- A collection's definition publishes as it does with the content in `data.db`, and the table there follows it in the same release, committed there first: a new collection gets its table (its indexes, its log's triggers, its line in `_collections`); a changed one's table is changed in place (`ALTER TABLE`) with every row: a field added is a column added, a field taken away a column dropped, a field whose type there changes a column made again with its values, and the indexes and triggers are made again to match.
- The rows there are written as the release converts the records, by the same rules as in `data.db`. A field taken away keeps its values in the harness's copy of each record, as anywhere, and they come back with the field; there they go with the column. A rename is a field taken away and one added: the harness has no rename.
- A row held back there is left as it was and looked at again under the new definition: one the definition now lets in goes live with the release; one still held is not written over.
- A change another program made there that the site has not caught up with yet is copied in first and converted with the rest.
- Refused whole, nothing changed on either side, in words that say why: a new collection named as a table the system already has there; a unique field whose values repeat there, rows held back included; a field taken away, or whose type there changes, that another program's index, trigger or view on the table uses (in SQLite's words). Otherwise what another program made on a table (an index, a trigger, a view) stays.
- A collection deleted keeps its table, its rows and its line in `_collections` there, as the harness keeps a deleted collection's records: another program may go on writing it, and restored the collection comes back with every row, those written meanwhile too.
- A column added, or made again for a type that changes there, goes last in the table: another program that writes or reads by position (`INSERT ... VALUES` with no column names, `SELECT *` read by place) sees the new order.
- A deleted collection's name stays taken, as with the content in `data.db`: restored, it changes like any other.
- The check before a publish does not look there: these refusals come only at the publish.
- A release stopped between its two commits is finished at the next start as any other, each value converted once.

## Not while the content is there

- While the content is there, a migration may not change a collection's table (the table follows the definition), `_collections` refuses every write but a release's, and the system has no surface moved in or out.

## Taken out

- `cms-harness take-out <system>` takes a moved system out whole. Its own database goes out as `data/app.db`, with the collections in it as the tables they are, and there is no `data/collections.db`: the content goes out once.
- It is taken while the server runs, the system's writer held meanwhile. What other programs wrote there before it is copied in first; the content then comes from one copy of the system's database taken in one go, so a commit another program makes meanwhile is in it whole or not at all.
- Nothing of the harness goes with it: `_hc_changes`, `_hc_releases`, `_hc_history`, `_hc_migrations` and every `_hc_` trigger are dropped from the copy, and `_collections` is a plain table there.
- The collection tables keep every column, `_owner`, `_slug`, `_version`, `_submitted_at`, `_updated_at`, `_i18n` and `_page` included. Times are written as in every take-out (`2026-12-05T10:00:00Z`), a link only the harness understood (`/_r/<id>`) becomes the record's page, and the indexes and triggers the system's migrations put on those tables are kept.
- `_ids` holds the next record number, and each table's own numbering (`sqlite_sequence`) starts past it, so a row another program adds never takes a record's number.
- Without the harness's triggers, a row written with `sql` or by another program gets no `_updated_at` and no new `_version`. `standalone/server.mjs`'s `db.create` and `db.update` still set them, and number past what such a row took.

## Measured

- Measured on a Mac (release build, `data.db` flushed with F_FULLFSYNC, the system's database with a plain fsync), function runs that create one record, three rounds of 3 s at 1, 4 and 16 runs at once: moved 114 to 175, 613 to 644 and 2,181 to 2,290 runs a second, against 164 to 218, 650 to 676 and 2,173 to 2,318 not moved. Before runs that write records shared batches, on the same Mac the same day: moved 140 to 147, 150 to 160 and 144 to 154; not moved 156 to 160, 584 to 633 and 2,119 to 2,145.
- On this Mac the system's database's flush (a plain fsync) costs little beside data.db's (F_FULLFSYNC): each batch still waits for both, one after the other, and on a disk where the two cost the same a moved system's batches take longer than one not moved. Not measured here.
- A new draft costs the same on both (about 4 ms).
- A definition published on a collection of 100,000 live records (same Mac, release build, each on a fresh site), not moved against moved: a field added 0.12 s against 0.40 s; a field added with a default (every record converted) 5.56 s against 5.93 s; a text field made rich text 1.09 s against 1.34 s. Moved, every row there is written again in the release's transaction there, and another program's writes wait for it.
- The command moved 100,000 live records in about 2 s, a visitor's write meanwhile waiting at most 0.5 s; 1,000,000 in 11 s, one write waiting 4.95 s, close to the 5 s after which it is refused.
