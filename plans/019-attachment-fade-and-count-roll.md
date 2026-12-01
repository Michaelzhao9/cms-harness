# 019 — Make the attachment thumbnail's fade run, and keep the pending count's roll from starting over

- **Status**: DONE (executed 2026-12-01: bc73cf3)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css` and `src/web/admin.js`; if the quoted code is not found, STOP)
- **Severity**: LOW
- **Category**: Interruptibility
- **Estimated scope**: 2 files (`src/web/admin.js` ~10 lines, `src/web/admin.css` ~4 lines)

## Problem

1. A picture added to the next message gets a card at once; its thumbnail is meant to fade in when the file has
   been read. The fade is started by adding a class one frame after inserting the image:

```js
/* src/web/admin.js:304-305 — current (inside fileCard) */
        pic.replaceChildren(img);
        requestAnimationFrame(() => img.classList.add('in'));
```

```css
/* src/web/admin.css:215-216 — current */
.fcard .pic img { width: 100%; height: 100%; object-fit: cover; opacity: 0; transition: opacity .25s var(--ease); }
.fcard .pic img.in { opacity: 1; }
```

   The image is inserted in the same task as the `requestAnimationFrame` call, so the callback usually runs before
   the browser has computed a style for the image at `opacity: 0`. The first style it ever gets is already
   `opacity: 1`, a transition has nothing to start from, and the thumbnail pops in. This is a reading of the
   code, not yet seen in a browser: step 1 checks it.

2. The publish button's pending count rolls in when it changes:

```js
/* src/web/admin.js:690-693 — current (inside setPending) */
    const c = $('.count', el);
    // The number that changed rolls in, so a change that landed is seen to land.
    if (c && c.textContent !== String(n) && n && !calm()) c.animate?.([{ opacity: 0, transform: 'translateY(4px)' }, { opacity: 1, transform: 'none' }], { duration: 200, easing: 'cubic-bezier(.23, 1, .32, 1)' });
    if (c) c.textContent = n;
```

   A second change within 200ms starts a new animation from `opacity: 0` on top of the one still running: the
   number blinks out and starts over. The curve is also typed by hand instead of read from the `--ease` token.

## Target

1. The thumbnail is at `opacity: 1` by default and fades in from `@starting-style { opacity: 0 }` over `200ms`
   with `var(--ease)`, declared inside a `@media (prefers-reduced-motion: no-preference)` block (with less
   motion, or in a browser without `@starting-style`, it is simply there). The `requestAnimationFrame` line and
   the `.in` rule for this image are removed.

```css
/* target — the base rule */
.fcard .pic img { width: 100%; height: 100%; object-fit: cover; }
/* target — inside the no-preference block that holds `.note { animation: hc-settle .2s var(--ease) both; }` */
  /* A picture's thumbnail fades in on its card when the file has been read. */
  .fcard .pic img { transition: opacity .2s var(--ease); }
  @starting-style { .fcard .pic img { opacity: 0; } }
```

2. A roll that is still under way is left to finish: the number changes inside it and nothing starts over. (The
   audit suggested cancelling the running animation and starting a new one; that would still show the jump back
   to `opacity: 0`, which is the thing to cure, so the running one is kept instead.) The curve comes from a
   helper `easeOut()` that reads `--ease` from the stylesheet once. Plan 010 uses the same helper in `dismiss()`.

```js
/* target — inside setPending */
    const c = $('.count', el);
    // The number that changed rolls in, so a change that landed is seen to land. A roll still under way is left
    // to finish with the new number in it: it never starts over.
    if (c && c.textContent !== String(n) && n && !calm() && c.animate && !c.getAnimations().length) c.animate([{ opacity: 0, transform: 'translateY(4px)' }, { opacity: 1, transform: 'none' }], { duration: 200, easing: easeOut() });
    if (c) c.textContent = n;
```

## Repo conventions to follow

- Token: `--ease: cubic-bezier(.23, 1, .32, 1)` in `admin.css` `:root`. Entry without script is done with
  `@starting-style`, written the way `admin.css` already does it (~line 1111):
  `.chat-floating .chat.open :is(.log, .chat-bar) { transition: … }` followed by
  `@starting-style { .chat-floating .chat.open :is(.log, .chat-bar) { opacity: 0; translate: 0 8px; } }`.
- JS motion checks `calm()`. `admin.js` is plain ES2020 (no `||=` / `??=`). Comments are present-tense English
  sentences about what the person sees.

## Steps

1. Browser check first (no code change). Run the binary as it is, open `/admin` in Chrome, DevTools → Animations
   panel, playback 10%. Click the paperclip and add a PNG or JPEG.
   - If the thumbnail pops in and no `opacity` transition for the `img` appears in the panel: the problem is
     confirmed.
   - If it fades over ~2.5s (250ms at 10%): the class happened to land a frame later on this machine. The fade
     still depends on that timing.
   In both cases go on with the steps; write in your report which of the two you saw.
2. `src/web/admin.js`, in `fileCard`: delete the line `        requestAnimationFrame(() => img.classList.add('in'));`.
   The line above it (`pic.replaceChildren(img);`) stays.
3. `src/web/admin.css`: replace the two lines quoted in Problem 1 with the single base rule from Target 1. Do not
   touch any other `.in` rule (`.in` is also the class of text fields, e.g. `:is(input, select, textarea).in`).
4. `src/web/admin.css`: in the block that starts `@media (prefers-reduced-motion: no-preference) {` and contains
   `.note { animation: hc-settle .2s var(--ease) both; }` (~line 1318), add the three lines from Target 1 directly
   after the line `[data-log] .note { animation: none; }` (or after a `[data-log] .turn.arrive { … }` rule if
   plan 004 has put one there).
5. `src/web/admin.js`: run `grep -n "function easeOut" src/web/admin.js`. If it prints a line (plan 009 or 010 has
   been executed), add nothing. If it prints nothing, insert this directly after the function `calm()`:

```js
/** The curve everything here arrives, leaves and answers with: `--ease` of admin.css, read once. */
let easeCurve;
function easeOut() {
  if (!easeCurve) easeCurve = getComputedStyle(document.documentElement).getPropertyValue('--ease').trim() || 'ease-out';
  return easeCurve;
}
```

6. `src/web/admin.js`, in `setPending`: replace the comment line and the `if (c && c.textContent !== String(n) …`
   line quoted in Problem 2 with the two comment lines and the one `if` line from Target 2. The lines around them
   stay.

## Boundaries

- Do NOT edit `dismiss()`: plan 010 owns it (it has the other hand-typed `cubic-bezier`; leave that one).
- Do NOT touch `showWord` (plan 009) or `apply` (plan 004).
- No markup change, no new text, no new dependencies.
- If a step does not match the code found, STOP and report instead of improvising.

## Verification

- **Mechanical** (from the repository root):
  - `grep -n "img.classList.add('in')" src/web/admin.js` and `grep -n "pic img.in" src/web/admin.css` print nothing.
  - `node --check src/web/admin.js` prints nothing.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the rebuilt binary, open `/admin` in Chrome.
  - Animations panel at 10%: add a picture with the paperclip. The card is there at once; the thumbnail fades
    from clear to full over 2s (200ms at 10%), and an `opacity` transition for the `img` shows in the panel. Add
    three pictures at once: each fades by itself, none pops.
  - Ask the assistant for two small changes in one message, or run in the console
    `document.querySelector('[data-publish] .count').getAnimations().length` right after a change lands: the
    count rises 4px and fades in once per change; when two changes land within 200ms the number changes inside
    the roll that is running and never blinks back to nothing.
  - Rendering → "Emulate CSS prefers-reduced-motion: reduce": the thumbnail and the count appear at once, with no
    movement and no blank moment.
- **Done when**: the two greps print nothing, the four commands pass, and the thumbnail's fade is seen in the
  Animations panel.
