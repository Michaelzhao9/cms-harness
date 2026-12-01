# Systems refactor, phases 3 and 4: taking in and out, and the preview — implementation plan

> Follows phases 1 and 2. Process rule from the owner (2026-12-01): build every feature first; test and review at
> the end. While building: compile, clippy, and each piece's own new tests only.

**Spec:** `docs/superpowers/specs/2026-12-01-systems-refactor-design.md` (principles 3, 6, 7; "The preview").

## Phase 3 — taking in and taking out

1. **Reading what a front end asks of a back end.** A tool `read_front_end` (system, files or a zip as `wrap_project`
   takes them): lists every back-end call the pages make — `fetch`/`XMLHttpRequest`/`axios`/form `action`s/
   `EventSource`/`WebSocket` addresses and methods, what each sends (from the code around it: JSON keys, form field
   names) and what it reads of the answer (keys used), how it signs in (where a token is kept, which header), and the
   addresses of pages it links to. Plain JSON for the AI, no guessing presented as fact: each item says how sure.
2. **Wrap reversed.** `wrap_project` keeps the front end's files and its addresses as they are (no rewriting of its
   calls); what it cannot keep it names. The adaptation moves to the back end: the AI, with `read_front_end`'s list,
   writes the routes, handlers, migrations, forms and interface description of phase 2 so that every call is
   answered at the address the front end already uses. `check_system` then calls each listed address as the front
   end would and reports what is not answered or answered in another shape.
3. **Taking a system out.** Tool and command `export_system <name> <dir>`: the front-end files as published, the
   uploads they use, `app.db` (SQLite; from Postgres, converted to a SQLite file), `interface.md`, and a short
   `README` saying what the front end needs from a back end. Nothing of the ledger, no keys, no harness files.
   Taken out from a system whose pages are dynamic, the export says plainly that a back end must be provided.

## Phase 4 — the preview

1. **A new page in the preview** starts in the system's own look: the harness finds the page its other pages share
   (layout, header, footer, styles) and makes a new page file with that frame and an empty middle; the preview opens
   on it. A button in the preview's bar; the AI can do the same.
2. **Writing in place.** Text of a page is edited where it stands (click, type); a new block of text added under the
   pointer; Enter, paste as plain text, undo/redo. Where the text comes from a record's field, the field changes;
   where it is written in a page file, the file changes.
3. **Pictures in place**: dragged or pasted into the preview, uploaded to the system's uploads, placed where dropped,
   moved and resized with the existing handles.
4. **One record its own layout.** Editing a record's page changes that record only: its layout overrides live with
   the record (today's `layout_record` work); a change meant for all records of its kind is offered by the AI
   ("只这一条 / 所有的都这样"); parts deliberately changed on one record stay when the shared template changes.
5. **By-hand edits written into the system's files at publish.** Today `setting:canvas` keeps them apart and the
   harness applies them at render; at publish the harness writes each edit into the page file or the system's
   stylesheet it belongs to, so the published front end carries them by itself (principle 7). Drafts keep using the
   overlay so nothing is written before publish.
6. **Phones**: the preview's phone width shows the phone layout; where a free layout does not fit, the AI offers the
   fix; with no model, a system template lays the content out.
