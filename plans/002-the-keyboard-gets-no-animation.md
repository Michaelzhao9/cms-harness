# 002 — What the keyboard asks for is there at once

- **Status**: DONE (executed 2026-12-01: 7c3c83f)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: HIGH
- **Category**: Purpose & frequency
- **Estimated scope**: 2 files (`src/web/admin.js`, `src/web/admin.css`), about 20 changed lines
- **Depends on**: plan 001 (it rewrites `setMode`; execute 001 first)

## Problem

Keyboard-initiated actions must never animate: someone who reaches for a shortcut repeats it all day and wants the
result, not a show. Three keyboard paths animate today.

1. Cmd/Ctrl+K with the chat as the round button runs the whole 240ms size morph; with the chat as the bar it
   focuses the box, which opens the conversation with its 8px rise.

```js
// src/web/admin.js:573 — current
document.addEventListener('keydown', (e) => {
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k' && chat) {
    e.preventDefault();
    if (mode() === 'mini') setMode('floating', true);
    else ask?.focus();
  }
  if (e.key === 'Escape') {
    if (pickOn) setPick(false);
    $$('details[data-menu][open]').forEach((d) => d.removeAttribute('open'));
  }
});
```

2. Escape closes the open menus, and they fade out over 100ms:

```css
/* src/web/admin.css:1106 — current */
  @supports selector(::details-content) {
    .menu::details-content { opacity: 0; pointer-events: none; transition: opacity .1s ease, content-visibility .1s allow-discrete; }
    .menu[open]::details-content { opacity: 1; pointer-events: auto; transition-duration: 0s; }
  }
```

3. A menu or a fold opened with Enter or Space on its focused `<summary>` plays the same entrance as a click
   (`.menu[open] > .pop { animation: pop-in .16s var(--ease); }` at `admin.css:1105`, and the fold's
   `block-size .2s` at `admin.css:1102`).

## Target

```js
// src/web/admin.js — target: a helper placed directly after the calm() function
/** Runs `fn` for the keyboard: nothing eases, the result is there at once. The page is marked `keys` until the
 * frame after next, and admin.css switches its entrances and exits off under that mark. */
function atOnce(fn) {
  const root = document.documentElement;
  root.classList.add('keys');
  fn();
  requestAnimationFrame(() => requestAnimationFrame(() => root.classList.remove('keys')));
}
```

`setMode` takes a third argument that skips the morph (shown here on top of plan 001's version: only the
signature and the `animate` call change):

```js
// src/web/admin.js — target
function setMode(m, focus, still) {
  if (!shell || chatMode === m) return;
  chatMode = m;
  const change = () => {
    shell.classList.remove('chat-docked', 'chat-floating', 'chat-mini');
    shell.classList.add(`chat-${chatMode}`);
  };
  // (`still`: asked for from the keyboard, so it does not morph.)
  if (still) change();
  else animate(change, 'vt-chat');
  // On a page where the conversation steps aside by itself, opening it is for now: what the admin chose is kept.
  if (!('chatAside' in shell.dataset)) send('/admin/prefs', form({ chat: m })).catch(() => {});
  if (focus && m !== 'mini') setTimeout(() => ask?.focus(), 0);
}
```

```js
// src/web/admin.js — target: the keydown handler
document.addEventListener('keydown', (e) => {
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k' && chat) {
    e.preventDefault();
    atOnce(() => {
      if (mode() === 'mini') setMode('floating', true, true);
      else ask?.focus();
    });
  }
  if (e.key === 'Escape') {
    if (pickOn) setPick(false);
    atOnce(() => $$('details[data-menu][open]').forEach((d) => d.removeAttribute('open')));
  }
});
```

```css
/* src/web/admin.css — target: added at the end of the same @media (prefers-reduced-motion: no-preference) block
   that holds the rules quoted in Problem (after the floating conversation's @starting-style line and, if plan 001
   ran, its `.vt-chat …` line) */
  /* What the keyboard asks for is there at once: admin.js marks the page `keys` for that moment, and a menu or a
     fold opened from its focused summary (Enter, Space) does not unroll. */
  .keys :is(.menu, .cmenu)::details-content, .keys .chat-floating .chat.open :is(.log, .chat-bar) { transition: none; }
  :is(.menu, .cmenu):has(> summary:focus-visible) > :is(.pop, .cpop) { animation: none; transition: none; }
  .shell details:has(> summary:focus-visible)::details-content { transition: none; }
```

(`.cmenu` and `.cpop` are the small menus of the element bar over the preview: Escape closes them through the same
`details[data-menu]` selector, so the same rules name them. `:focus-visible` is true on a summary reached with the keyboard and false after a mouse click in the browsers
this admin supports, which is what tells the two apart without any script.)

## Repo conventions to follow

- Helpers that concern motion live together near the top of `src/web/admin.js`: `animate()`, `calm()`, `dismiss()`.
  Put `atOnce()` directly after `calm()`. JSDoc-style comment in plain sentences, like theirs.
- CSS for motion that only some people get sits inside `@media (prefers-reduced-motion: no-preference) { … }`;
  exemplar: the block quoted in Problem.
- A mark on the root element while something runs is the existing pattern (`vt-nav`, `vt-chat`, set by `animate()`).

## Steps

1. Execute plan 001 first if it has not been (this plan edits the `setMode` it produces). If `setMode` still reads
   `mode() === m` in its guard, STOP: 001 has not run.
2. Add `atOnce()` after `calm()` in `src/web/admin.js`.
3. Replace `setMode` with the Target version.
4. Replace the `keydown` handler quoted in Problem with the Target version.
5. Add the three CSS rules from Target to `src/web/admin.css`, in the block and position described.
6. Read the other `keydown` handlers in `admin.js` (search `e.key === 'Escape'`: near lines 1585, 1710, 1849) and
   in `src/web/preview.js` (near lines 548-575). Confirm in your report that each one's result is already instant;
   change nothing there.

## Boundaries

- Do NOT change what the shortcuts do, only that they do not animate.
- Do NOT touch `animate()`, `openLog()`, `dismiss()`, the sidebar fold, or any other caller of `setMode` (they
  pass two arguments and keep morphing).
- Do NOT change the menu's or the fold's entrance for the mouse (plans 011 and 016 own those).
- No markup changes, no new dependencies. If the code does not match, STOP and report.

## Verification

- **Mechanical**: from the repository root:
  - `node --check src/web/admin.js` prints nothing.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome, DevTools → Animations panel at 10% (and
  `:root { --vt: 2.4s; }` for the morph).
  - Chat as the round button, press Cmd/Ctrl+K: the bar is simply there, with the cursor in it. No morph.
  - Click the round button with the mouse instead: it still morphs.
  - Chat as the bar, conversation closed, press Cmd/Ctrl+K: the conversation is there at once; click into the box
    with the mouse instead: it still rises.
  - Open a menu with the mouse, press Escape: it is gone at once; click elsewhere instead: it still fades.
  - Tab to a menu's button, press Enter: the menu is there at once; click it: it still opens with its entrance.
  - Tab to a fold in the sidebar, press Enter: it is open at once; click it: it still folds over 200ms.
  - After any of these, `document.documentElement.className` in the console no longer contains `keys`.
- **Done when**: every keyboard path above shows no motion at 10% playback and every mouse path still shows its own.
