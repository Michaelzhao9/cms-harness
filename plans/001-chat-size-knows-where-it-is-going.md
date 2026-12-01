# 001 — The chat's size is known the moment it is asked for

- **Status**: DONE (executed 2026-12-01: 023bed2)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: HIGH
- **Category**: Interruptibility
- **Estimated scope**: 2 files (`src/web/admin.js`, `src/web/admin.css`), about 15 changed lines

## Problem

The chat has three sizes, a class on the shell: `chat-docked` (a column), `chat-floating` (a glass bar at the
bottom) and `chat-mini` (a round button). `setMode` changes the class inside a view transition, and a view
transition runs its callback a frame later. `mode()` reads the class, so right after `setMode(...)` it still
answers with the OLD size.

```js
// src/web/admin.js:48 — current
function mode() {
  return ['docked', 'floating', 'mini'].find((m) => shell.classList.contains(`chat-${m}`)) || 'docked';
}
```

```js
// src/web/admin.js:89 — current
function setMode(m, focus) {
  if (!shell || mode() === m) return;
  animate(() => {
    shell.classList.remove('chat-docked', 'chat-floating', 'chat-mini');
    shell.classList.add(`chat-${m}`);
  }, 'vt-chat');
  // On a page where the conversation steps aside by itself, opening it is for now: what the admin chose is kept.
  if (!('chatAside' in shell.dataset)) send('/admin/prefs', form({ chat: m })).catch(() => {});
  if (focus && m !== 'mini') setTimeout(() => ask?.focus(), 0);
}
```

Three things go wrong because of it:

1. The conversation does not open above the bar when the chat becomes the bar. Both callers ask the old size:

```js
// src/web/admin.js:553 — current
    setMode(e.submitter.value, true);
    if (mode() === 'floating') openLog(running ? false : true);
```

```js
// src/web/admin.js:787 — current
    if (mode() === 'mini') setMode('floating', true);
    if (mode() === 'floating') openLog(true);
```

   and the focus that `setMode` schedules (`setTimeout(() => ask?.focus(), 0)`) fires before the callback too, so
   this listener sees the old size as well:

```js
// src/web/admin.js:527 — current
ask?.addEventListener('focus', () => mode() === 'floating' && openLog(true));
```

   It only works for people with reduced motion, where `animate()` runs the change at once.

2. A double press starts a second view transition: the guard `mode() === m` still sees the old size, the first
   morph is cut short (a visible jump), and the choice is posted to `/admin/prefs` twice.

3. When the log does open during the morph (after this fix), its own entrance would play inside the morph: the
   log rises 8px while the whole chat is already changing shape. One motion at a time.

```css
/* src/web/admin.css:1110 — current */
  /* The conversation above the floating bar comes up out of the bar. */
  .chat-floating .chat.open :is(.log, .chat-bar) { transition: opacity .16s ease, translate .2s var(--ease); }
  @starting-style { .chat-floating .chat.open :is(.log, .chat-bar) { opacity: 0; translate: 0 8px; } }
```

## Target

The size the chat is going to is kept in a variable that changes at once; the class follows inside the transition.
Everything that asks "which size" asks the variable.

```js
// src/web/admin.js — target (replaces mode() and setMode())
// The chat's size as it was asked for. The class on the shell follows it inside a transition, a frame later, so
// what comes right after a change (opening the conversation, putting the cursor in the box) asks this.
let chatMode = ['docked', 'floating', 'mini'].find((m) => shell?.classList.contains(`chat-${m}`)) || 'docked';

function mode() {
  return chatMode;
}
```

```js
// src/web/admin.js — target
function setMode(m, focus) {
  if (!shell || chatMode === m) return;
  chatMode = m;
  animate(() => {
    shell.classList.remove('chat-docked', 'chat-floating', 'chat-mini');
    shell.classList.add(`chat-${chatMode}`);
  }, 'vt-chat');
  // On a page where the conversation steps aside by itself, opening it is for now: what the admin chose is kept.
  if (!('chatAside' in shell.dataset)) send('/admin/prefs', form({ chat: m })).catch(() => {});
  if (focus && m !== 'mini') setTimeout(() => ask?.focus(), 0);
}
```

(The callback adds the class of `chatMode`, not of `m`: when two changes come in one frame, the transition that
survives lands on the size asked for last.)

While the chat changes size, the conversation that opens with it arrives with the morph and has no entrance of its
own:

```css
/* src/web/admin.css — target: one line added right after the @starting-style line quoted above, inside the same
   @media (prefers-reduced-motion: no-preference) block */
  /* (When it opens because the chat itself is changing size, it comes with that one motion, not with its own.) */
  .vt-chat .chat-floating .chat.open :is(.log, .chat-bar) { transition: none; }
```

## Repo conventions to follow

- `animate(change, kind)` in `src/web/admin.js` runs a change as a view transition and marks the root element with
  `kind` (`vt-chat`) while it runs; `admin.css` hangs rules on `.vt-chat` (exemplar: `.vt-chat::view-transition-old(chat)`
  in the block that starts with the comment `/* ---- motion: the chat's sizes and the sidebar's fold morph instead of jumping ----`).
- Module-level state is a `let` near the top of `admin.js` beside `let running`, `let picked`, with a comment that
  says what it is for the person using the admin (see the comments quoted above for the voice).
- `shell` can be null on pages without the admin shell: every use is guarded (`shell?.` or `if (!shell) return`).

## Steps

1. In `src/web/admin.js`, replace the `mode()` function quoted in Problem with the `chatMode` variable and the new
   `mode()` from Target. `shell` is defined above it (`const shell = $('.shell')` or similar: confirm, and keep the
   new `let` below that definition).
2. In the same file, replace `setMode` with the Target version. Nothing else in the function changes.
3. Do NOT change the callers (`admin.js` lines near 345, 477, 527, 553, 576, 787, 1109, 1576): they call `mode()`
   and `setMode()` and now get the right answer. Read each one and confirm it needs no change; list them in your
   report.
4. In `src/web/admin.css`, add the one `.vt-chat …` rule from Target directly after the `@starting-style` line
   quoted in Problem, inside the same `@media` block.

## Boundaries

- Do NOT touch `animate()`, `openLog()`, the keyboard handler (plan 002 owns it) or the sidebar fold (plan 007).
- Do NOT change the other rules for `.chat-floating .chat.open` (plan 020 reworks them); add only the one line.
- No markup changes, no new dependencies.
- If `mode()` or `setMode()` does not match the quoted code, STOP and report instead of improvising.

## Verification

- **Mechanical**: from the repository root:
  - `node --check src/web/admin.js` prints nothing.
  - `grep -n "classList.contains(\`chat-" src/web/admin.js` shows exactly one place (the `chatMode` initialiser).
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome with a conversation that has at least one turn.
  - Docked → press the "floating" size button: the bar appears AND the conversation is open above it (before the
    fix it was not).
  - Mini → press the round button: the bar appears with the conversation open, the cursor is in the box.
  - Set `:root { --vt: 2.4s; }` in DevTools and repeat: the conversation comes in as part of the morph; it does not
    separately slide up 8px inside it.
  - Double-click a size button quickly: one morph, no jump; DevTools → Network shows one `POST /admin/prefs`.
  - In floating size with the conversation closed, click into the box: the conversation still rises (its own
    entrance is untouched outside a size change).
  - DevTools → Rendering → emulate `prefers-reduced-motion: reduce`: sizes change at once and the conversation opens.
- **Done when**: the three checks above that failed before now pass, and no test or lint fails.
