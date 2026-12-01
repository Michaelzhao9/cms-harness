# 004 — Update the chat log in place instead of redrawing it on every event

- **Status**: DONE (executed 2026-12-01: 8ba25af)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css` and `src/web/admin.js`; if the quoted code is not found, STOP)
- **Severity**: HIGH
- **Category**: Interruptibility + Performance
- **Estimated scope**: 2 files (`src/web/admin.js` ~45 lines, `src/web/admin.css` ~4 lines)

## Problem

While the assistant answers, the server sends the whole log as HTML on every event of the stream, and `apply`
throws the old DOM away each time:

```js
/* src/web/admin.js:606-619 — current */
function apply(view) {
  if (!shell || !log) return;
  const was = running;
  shell.dataset.chatId = view.id;
  const open = new Set($$('details[data-k][open]', log).map((d) => d.dataset.k));
  const nearBottom = log.scrollHeight - log.scrollTop - log.clientHeight < 80;
  const stepsBefore = log.querySelectorAll('.steps li').length;
  log.innerHTML = view.html;
  // Only what is new arrives: the log is drawn afresh each time, and what was there already should not move.
  if (stepsBefore) [...log.querySelectorAll('.steps li')].slice(stepsBefore).forEach((li) => li.classList.add('new'));
  chat.classList.toggle('has-log', !!$('.turn', log));
  for (const d of $$('details[data-k]', log)) if (open.has(d.dataset.k)) d.open = true;
  if (nearBottom || view.running) log.scrollTop = log.scrollHeight;
  markActive();
```

Five things go wrong because of that one line (`log.innerHTML = view.html`):

- (a) The cursor at the end of the reply being written (`src/web/admin.css:135`,
  `.reply.live > :last-child::after { … animation: hcpulse 1s ease-in-out infinite; }`) is made again on every
  event, so its pulse starts over several times a second and never completes.
- (b) A new step's entrance (`src/web/admin.css:1298`, `.steps ol > li.new { animation: hc-step-in .28s var(--ease); }`)
  is cut by the next event, and `if (stepsBefore)` means the first step of a log never animates.
- (c) A fold of steps the person closes during a run opens again on the next event: the server writes
  `<details class="steps" data-k="{{ t.k }}"{% if t.running %} open{% endif %}>`
  (`src/web/templates/chat_log.html:36`) and `apply` only puts back the folds that were open.
- (d) Every picture in the log (`chat_log.html:26`, `<img src="/admin/chat/picture/…?small=1" …>`) is made again
  and decodes again on every event.
- (e) A new turn (the person's message and the start of the answer) appears all at once, with no entrance.

What the log holds (`chat_log.html`): direct element children of `[data-log]` are one `<div class="turn">` per
message, in order (turn `i` always has `t.k = i + 1`, `src/web/chat.rs:165`), then at most one `.standing`; or a
single `.setup` / `.empty` when there are no turns. Only the last turn changes while an answer is written. Inside
a turn the children are, in order: `.bubble`, `.tasks`, `details.steps` (a `summary` and an `ol` of `li.step`),
`.reply`…, `p.thought`, `.reply.live`, `.card.changes`, `.consent`…, `.ask`, `.note`, `.stopped`. A reply's
markdown (`src/render.rs` `reply_html`) is always block elements (`p`, `ul`, `ol`, `blockquote`, `pre`,
`div.tw`), never bare text.

## Target

- The write is skipped when `view.html` is the same string as the last one applied.
- Otherwise the new HTML is parsed into a `<template>` and the log is changed child by child, matched by place:
  a child whose HTML is what the server wrote last time is left untouched; `.turn`, `details.steps`, its
  `summary`, its `ol` and `.reply.live` are changed from inside by the same rule (so earlier steps, earlier
  paragraphs, pictures and the fold itself are never re-created); any other child that differs is replaced.
- Folds: a `details.steps` that is kept keeps whatever state the person left it in. For the rare one that is
  re-created, the ones the person closed by a click during this run are remembered in a `Set` of `data-k` and
  closed again; the existing "put back the open ones" stays.
- Steps beyond the count before the write get `.new` (no `if (stepsBefore)`: the first step animates too).
- Turns beyond the count before the write get `.arrive`: one entrance, the existing `hc-settle` keyframe (6px rise
  and fade), `200ms`, `var(--ease)`, only under `prefers-reduced-motion: no-preference`. Turns in the page as it
  loaded never get it (the count before the first write already includes them).
- `.new` and `.arrive` are taken off when their animation ends or is cancelled, so reopening the floating log
  (`display: none` → shown) does not play them again.
- The cursor: the paragraph it ends is still replaced as its text grows, so its pulse is set to the page's clock
  (`startTime = 0`) after each write: every re-created cursor is at the same point of the same 1s cycle and the
  pulse reads as continuous.
- Scrolling (`nearBottom || view.running`), `has-log`, `markActive()` and everything after them are unchanged.

## Repo conventions to follow

- Vanilla ES module, no dependencies. Helpers already in `admin.js`: `$`, `$$`, `calm()`. Curve token
  `--ease: cubic-bezier(.23, 1, .32, 1)` in `admin.css` `:root`.
- Comments are plain present-tense English sentences saying what the thing does for the person, e.g. (admin.js)
  `// A surface in the nav folds on its own (<details>); this only remembers how the admin left it. Saved on the`
  `// click, not on `toggle`, which also fires for one that comes open with the page.` Imitate that; no TODOs.
- Entrances live in the block `@media (prefers-reduced-motion: no-preference) { .toast { animation: hc-note-in … } .note { animation: hc-settle .2s var(--ease) both; } … }` near `admin.css:1318`.

## Steps

1. `src/web/admin.js`: directly above `function apply(view) {` insert:

```js
/** What the server last wrote for an element of the log: the live one may have been opened, marked or pressed since. */
const wrote = new WeakMap();
/** The log's HTML as it was last drawn, and the folds of steps the person closed while this answer is written. */
let drawn = null;
const shut = new Set();
/** The parts of the log that are changed from inside, so that what did not change in them stays as it is. */
const KEPT = '.turn, details.steps, .steps > summary, .steps > ol, .reply.live';

/** Makes `live` hold what `next` holds and touches only what differs. A child that is the same as last time is
 * left alone: its picture is not loaded again, its entrance is not cut, its fold stays as the person left it.
 * One of the parts above is changed from inside; anything else is replaced. Children are matched by place, so one
 * put in before others redraws the ones after it, as the whole log was redrawn before. */
function redraw(live, next) {
  const from = [...live.children];
  const to = [...next.children];
  to.forEach((b, i) => {
    const a = from[i];
    const html = b.outerHTML;
    if (!a) live.append(b);
    else if ((wrote.get(a) ?? a.outerHTML) !== html) {
      if (a.tagName === b.tagName && a.matches(KEPT) && b.matches(KEPT)) redraw(a, b);
      else a.replaceWith(b);
    }
    wrote.set(a?.isConnected ? a : b, html);
  });
  from.slice(to.length).forEach((a) => a.remove());
}

// A fold of steps the person closes while the answer is being written stays closed: noted on the click (as the
// sidebar's folds are), which comes before the fold has changed.
log?.addEventListener('click', (e) => {
  const d = e.target.closest('.steps > summary')?.parentElement;
  if (!d || !running) return;
  if (d.open) shut.add(d.dataset.k);
  else shut.delete(d.dataset.k);
});
// What has arrived has arrived: opening the conversation again does not play it a second time.
for (const over of ['animationend', 'animationcancel']) log?.addEventListener(over, (e) => e.target.classList?.remove('new', 'arrive'));
```

2. `src/web/admin.js`, in `apply`: replace exactly the lines from `const open = new Set(` through `markActive();`
   (quoted in Problem) with:

```js
  if (view.html !== drawn) {
    drawn = view.html;
    const open = new Set($$('details[data-k][open]', log).map((d) => d.dataset.k));
    const nearBottom = log.scrollHeight - log.scrollTop - log.clientHeight < 80;
    const stepsBefore = log.querySelectorAll('.steps li').length;
    const turnsBefore = log.querySelectorAll('.turn').length;
    const next = document.createElement('template');
    next.innerHTML = view.html;
    // (An answer with no element in it is an error's text: shown as it is.)
    if (next.content.children.length) redraw(log, next.content);
    else log.innerHTML = view.html;
    // Only what is new arrives: a step just taken, a message just sent. What was there already does not move.
    [...log.querySelectorAll('.steps li')].slice(stepsBefore).forEach((li) => li.classList.add('new'));
    [...log.querySelectorAll('.turn')].slice(turnsBefore).forEach((t) => t.classList.add('arrive'));
    // The cursor is made again with the paragraph it ends: its pulse is set to the page's clock, so it goes on
    // from where it was instead of starting over.
    for (const a of log.getAnimations?.({ subtree: true }) || []) if (a.animationName === 'hcpulse') a.startTime = 0;
    chat.classList.toggle('has-log', !!$('.turn', log));
    for (const d of $$('details[data-k]', log)) {
      if (shut.has(d.dataset.k)) d.open = false;
      else if (open.has(d.dataset.k)) d.open = true;
    }
    if (nearBottom || view.running) log.scrollTop = log.scrollHeight;
    markActive();
  }
  if (!view.running) shut.clear();
```

   The lines before it (`if (!shell || !log) return;`, `const was = running;`, `shell.dataset.chatId = view.id;`)
   and everything from `setRunning(view.running);` to the end of `apply` stay exactly as they are.

3. `src/web/admin.css`: replace the comment

```css
/* A step that has just been taken arrives (the script marks it); the ones before it stay put, though the log is
   drawn afresh on every event. */
```

   with

```css
/* A step that has just been taken arrives (the script marks it); the ones before it stay put: the log is changed
   in place, never drawn afresh. */
```

   Do not change the rule under it (`.steps ol > li.new { animation: hc-step-in … }`): plan 009 owns its duration.

4. `src/web/admin.css`: inside the block that starts `@media (prefers-reduced-motion: no-preference) {` and holds
   `.note { animation: hc-settle .2s var(--ease) both; }`, add directly after the line
   `[data-log] .note { animation: none; }`:

```css
  /* A message just sent settles in once, with the start of its answer (admin.js marks it); the ones above it
     stay put. */
  [data-log] .turn.arrive { animation: hc-settle .2s var(--ease); }
```

   No reduced-motion counterpart is needed: outside that block the turn is simply there at once.

## Boundaries

- Do NOT touch `src/web/templates/chat_log.html`, `src/web/chat.rs` or any other file: no markup change.
- Do NOT change anything in `apply` after the replaced lines (`setRunning`, `setPhase`, `setPending`, the stream
  closing, `noteChange`, `ended`), nor `listen`, `fetchView`, `markActive`.
- Do NOT change `hcpulse`, `hc-step-in`, `hc-settle`, or `[data-log] .note { animation: none; }`.
- Plan 009 edits `showWord`/`setPhase` and the `hc-step-in` duration; plan 019 edits `setPending`. Leave them.
- No new dependencies. If a quoted piece is not found as quoted, STOP and report instead of improvising.

## Verification

- **Mechanical** (from the repository root):
  - `node --check src/web/admin.js` prints nothing.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome with the chat docked, and send a message that
  makes the assistant take several steps and write a few paragraphs (attach a picture to it). Confirm:
  - DevTools → Elements, expand `#chat-log`: while the answer streams, only the last paragraph of
    `.reply.live` (and a new `li` now and then) flashes as changed; earlier `.turn` elements, the `.bubble` and its
    `<img>` never flash. In the Network panel the picture is requested once, not on every event.
  - Animations panel at 10%: the cursor's pulse fades down and back up in one unbroken 1s cycle; it does not jump
    back to full opacity each time text arrives. If it does jump, report it (do not try another fix).
  - The first step of the answer rises in like the later ones, and no step's entrance is cut short by the next
    event. Steps that were already there do not move.
  - Close the "过程" fold while the answer is still running: it stays closed through the following events. Open
    it again: it stays open.
  - The message just sent and the start of its answer rise 6px and fade in once (200ms). Reload the page: the
    turns already there do not animate. In floating mode, close the log and open it again: no turn or step plays
    its entrance a second time.
  - Scroll up in the log when no answer is running and press a button in the log (approve / decline): the log
    does not jump to the bottom. While an answer runs the log follows the bottom as before.
  - Rendering → "Emulate CSS prefers-reduced-motion: reduce": a new turn and a new step appear at once with no
    movement; the cursor still pulses (opacity only).
- **Done when**: `log.innerHTML = view.html` remains only as the no-element fallback inside `apply`, the four
  commands pass, and every item of the feel check holds.
