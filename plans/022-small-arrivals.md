# 022 — Give six things that pop in the smallest entrance

- **Status**: DONE (executed 2026-12-01: 42eb5db)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in
  `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, not the line number; if the
  quoted code is not found, STOP)
- **Severity**: LOW
- **Category**: Missed opportunities
- **Estimated scope**: 1 file (`src/web/admin.css`), one new block of about 16 lines; no markup, no JS

## Problem

These appear from nothing (`display: none` to shown, in one frame) next to things that already settle in (a `.note`,
a toast, a menu). Each is occasional, none is keyboard-driven, so each can afford the smallest entrance.

```css
/* src/web/admin.css:29 — how `hidden` hides, for everything below that is toggled with it */
[hidden] { display: none !important; }

/* 1 + 2. src/web/admin.css:359-363 — the change navigator and the "published" pill, centred with a transform */
.navigator, .pubbed { position: absolute; z-index: 5; left: 50%; bottom: 22px; transform: translateX(-50%); display: flex; align-items: center; gap: 4px; padding: 5px 6px 5px 14px;
  border-radius: 999px; background: rgba(22, 22, 26, .82); backdrop-filter: blur(16px) saturate(1.6); color: #fff; font-size: 13px; line-height: 1; white-space: nowrap;
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, .12), 0 0 0 1px rgba(0, 0, 0, .2), 0 14px 32px -10px rgba(16, 16, 24, .5); }
.chat-floating .navigator { bottom: 100px; }
.chat-mini .navigator { left: 24px; bottom: 24px; transform: none; }

/* 3. src/web/admin.css:271-272 — the card of waiting files above the floating bar */
.chat-floating .composer .files { position: absolute; left: 12px; right: 12px; bottom: calc(100% + 8px); max-height: 124px; overflow-y: auto; padding: 8px; border-radius: 16px; background: #fff;
  box-shadow: 0 0 0 1px rgba(16, 16, 24, .08), 0 12px 32px -12px rgba(16, 16, 24, .28); }

/* 4. src/web/admin.css:388-389 — a record form's buttons, shown once something changed */
.js [data-dirty]:not(.is-dirty) [data-dirty-only] { display: none; }
.dirty { font-size: 13px; color: var(--mark-ink); }

/* 5. src/web/admin.css:227-230 — the drop overlay */
.drop { display: none; position: absolute; inset: 0; z-index: 6; align-items: center; justify-content: center; border-radius: inherit; background: rgba(255, 255, 255, .86);
  box-shadow: inset 0 0 0 2px var(--ink); pointer-events: none; }
.chat.dropping .drop { display: flex; }
```

How each becomes visible (read, not to be changed):

- Navigator: `templates/home.html:74` `<div class="navigator" … data-navigator hidden>`; `admin.js:888`
  `nav.hidden = count.hidden && !focused;`.
- Published pill: `templates/home.html:152`, rendered by the server only after a publish
  (`{% if published %}<div class="pubbed" role="status" data-published>`); it leaves through `dismiss()` (plan 010).
- Files card: `templates/chat.html:41` `<ul class="files" … data-file-list hidden>`; `admin.js:342`
  `fileList.hidden = waiting.length === 0;`.
- Save buttons: `templates/record.html:82-84` (`<button type="submit" class="btn" data-dirty-only>`,
  `<button type="reset" class="txt" data-dirty-only>`, `<span class="dirty" data-dirty-count hidden>`); `admin.js:1880`
  `f.classList.toggle('is-dirty', n > 0);` and `count.hidden = n === 0;`.
- Drop overlay: `admin.js:413` `chat.classList.toggle('dropping', !!over);`.
- Chat error: `templates/chat.html:56` `<p class="error" role="alert" data-chat-error hidden></p>`; `admin.js:186-190`
  `showError()` sets `errorBox.hidden = !text;`.

One trap: `.btn` and `.txt` already take their `transition` from this later, heavier rule, so a plain
`transition: opacity …` on `[data-dirty-only]` would lose to it:

```css
/* src/web/admin.css:1033-1034 — current */
:is(.btn, .btn2, .ib, .txt, .tagpick, .radio, .tabs a, .menu .pop a, .set > summary, .swatch, .seg button) {
  transition: background-color var(--fast) ease, color var(--fast) ease, border-color var(--fast) ease, box-shadow var(--fast) ease, transform var(--fast) var(--ease); }
```

## Target

One new block. Entrances only (exits stay as they are). `@starting-style` gives the style an element starts from
when it goes from `display: none` to shown, so no keyframes and no JS are needed; because only the entrance moves,
`display` itself needs no `allow-discrete` transition (the block at `admin.css:1111-1112` works the same way). Travel
uses the `translate` property, which adds to the pills' centring `transform` instead of replacing it. The chat error
reuses the `.note`'s own keyframes so the two settle alike.

```css
/* target — new block, directly after the line `@keyframes hc-note-in { … }` */
/* ---- small arrivals: what was not there a moment ago comes into place instead of appearing ----
   The pill that walks through a page's changes and the word that a publish went through come up a little; the
   card of waiting files rises out of the bar under it; a form's save buttons, the count beside them and the "let
   go" sheet over the conversation fade in; an error under the box settles in as a note does. Each only on the way
   in, and none of it for people who asked for less. */
@media (prefers-reduced-motion: no-preference) {
  .navigator, .pubbed { transition: opacity .18s var(--ease), translate .18s var(--ease); }
  .chat-floating .composer .files { transition: opacity .18s var(--ease), translate .18s var(--ease); }
  .chat.dropping .drop { transition: opacity .12s ease; }
  .dirty { transition: opacity .15s ease; }
  .js form.is-dirty [data-dirty-only] { transition: background-color var(--fast) ease, color var(--fast) ease, border-color var(--fast) ease, box-shadow var(--fast) ease, transform var(--fast) var(--ease), opacity .15s ease; }
  [data-chat-error] { animation: hc-settle .2s var(--ease) both; }
  @starting-style {
    .navigator, .pubbed { opacity: 0; translate: 0 6px; }
    .chat-floating .composer .files { opacity: 0; translate: 0 8px; }
    .chat.dropping .drop, .dirty, .js form.is-dirty [data-dirty-only] { opacity: 0; }
  }
}
```

Values: pills 6px + fade, 180ms `var(--ease)`; files card 8px (the gap between it and the bar) + fade, 180ms
`var(--ease)`; save buttons and count opacity only, 150ms `ease`; drop overlay opacity only, 120ms `ease`; chat error
6px + fade, 200ms `var(--ease)` (`@keyframes hc-settle { from { opacity: 0; transform: translateY(6px); } }`, already
in the file). Under reduced motion the block does not apply and everything appears at once, as today. A browser
without `@starting-style` also shows them at once.

Not included, on purpose:

- File cards and chips being added or removed one by one: the chips are rebuilt wholesale by `renderChips()`
  (`admin.js:206`), so every chip would replay on every change; a keyed rewrite is not worth it.
- Table rows after a delete: that is a page reload, there is no "before" to move from.

## Repo conventions to follow

- Tokens (`src/web/admin.css` `:root`): `--ease: cubic-bezier(.23, 1, .32, 1)` for what enters, `--fast: .14s` for
  hover and press. Plain `ease` for opacity-only fades, as in the exemplar.
- Exemplar to imitate, `admin.css:1110-1112`:
  `.chat-floating .chat.open :is(.log, .chat-bar) { transition: opacity .16s ease, translate .2s var(--ease); }` with
  `@starting-style { .chat-floating .chat.open :is(.log, .chat-bar) { opacity: 0; translate: 0 8px; } }`, inside
  `@media (prefers-reduced-motion: no-preference)`.
- Comments are plain present-tense sentences about what the person sees. No TODOs.

## Steps

1. Check for collisions first: `grep -n "\.navigator\|\.pubbed\|data-chat-error\|data-dirty-only\|\.dropping" src/web/admin.css`.
   If any of these selectors has already been given a `transition`, `animation` or `@starting-style` (plan 010 owns
   the pill's exit), STOP and report what you found.
2. Re-read the rule that starts `:is(.btn, .btn2, .ib, .txt, .tagpick,` and copy its `transition` value as it is now.
   If it differs from the one quoted above (an earlier plan changed it), use the current value in step 3, with
   `, opacity .15s ease` added at its end, and say so in your report.
3. In `src/web/admin.css`, insert the target block on a new line directly after the line that starts
   `@keyframes hc-note-in`. If that line is gone, insert it directly before the comment that starts
   `/* ---- a phone's tables:` and report it.
4. Confirm `@keyframes hc-settle` still exists (`grep -n "@keyframes hc-settle" src/web/admin.css`). If it does not,
   delete the `[data-chat-error]` line from the block and report it.

## Boundaries

- `src/web/admin.css` only, and only the new block. No markup, no JS, no text, no exits.
- Do NOT edit the quoted existing rules, `dismiss()`, `renderChips()`, `showError()` or `updateNavigator()`.
- Do NOT add `transition` on `display`, `will-change`, or a `transform` to the pills (their `transform` centres them).
- No new dependencies. If a step does not match the code found, STOP and report instead of improvising.

## Verification

- **Mechanical** (from the repository root):
  - `grep -c "@starting-style" src/web/admin.css` is one more than before the change.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, sign in, open `/admin` in Chrome; DevTools → Animations panel → 10%.
  - Navigator: in the Console, `const n = document.querySelector('[data-navigator]'); n.hidden = true; n.hidden = false`.
    The dark pill comes up 6px and fades in, and stays centred the whole way (it must not start half its width to
    the right: that would mean `transform` was used instead of `translate`). Repeat with the chat as the round
    button (the pill sits bottom left): same rise, no sideways move.
  - Published pill: open `/admin?published=1`. It rises in once with the page; six seconds later it leaves as before.
  - Files card: set the chat to the bar at the bottom, press the paperclip and pick a file. The white card rises out
    of the bar (8px) and fades in; adding a second file does not replay it.
  - Save buttons: open a record's form and type one character. 存为草稿, 取消 and the count fade in together, without
    moving; press 取消: they are gone at once. The button's hover and press still answer at the usual pace.
  - Drop sheet: drag a file from the desktop over the conversation: the sheet fades in quickly; dragging away, it
    is gone at once.
  - Chat error: `const e = document.querySelector('[data-chat-error]'); e.textContent = 'x'; e.hidden = false`:
    it settles up 6px like a note.
  - Rendering → "Emulate CSS prefers-reduced-motion: reduce": repeat each; everything appears at once, nothing
    travels, and hovers still change colour.
- **Done when**: the mechanical commands pass and each of the six arrives as described, once, with no change to how
  any of them leaves.
