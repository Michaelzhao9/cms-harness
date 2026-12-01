# 021 — The preview keeps its place when it is loaded again

- **Status**: DONE (executed 2026-12-01: b0b95ae)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: MEDIUM
- **Category**: Missed opportunities
- **Estimated scope**: 3 files (`src/web/preview.js`, `src/web/admin.js`, `src/web/admin.css`), about 45 added lines

## Problem

After the assistant changes something (`ended(view)` → `reloadFrames()`), and after hand edits that need a fresh
page (duplicate, remove, a link, a picture, an undo), the admin sets each preview's `src` again. The person was
looking at the middle of a page; the preview jumps back to the top and they have to scroll to find what changed.
The swap itself is a hard cut on a fully lit page.

```js
// src/web/admin.js:828-835 — current
// Loaded again without the `#…` of its address: set to the address it is already at with one, a browser only
// scrolls and loads nothing, and the preview would go on showing what was there before the change.
function reloadFrames() {
  for (const f of $$('[data-frame]')) {
    const path = page.path || stage?.dataset.path || '/';
    f.src = ((f.dataset.frame === 'live' ? liveBase : previewBase) + path).split('#')[0];
  }
}
```

```js
// src/web/admin.js:1076-1079 — current (inside the first window 'message' listener)
  if (m.type === 'hc:navigated') {
    setPage(m.path);
  } else if (m.type === 'hc:ready') {
    setPage(m.path);
```

The preview already keeps a little state of its own across loads, in `window.name` (its sandbox has no storage):

```js
// src/web/preview.js:53-66 — current
  // ---- history: the frame's own stack, kept in window.name (it survives navigations; storage does not exist here) ----
  const KEY = "hc-preview:";
  let hist = { stack: [], i: -1 };
  try { if (window.name.startsWith(KEY)) hist = JSON.parse(window.name.slice(KEY.length)); } catch (e) { /* start over */ }
  const navType = (performance.getEntriesByType("navigation")[0] || {}).type;
  const here = path();
  const firstLoad = hist.i < 0;
  if (navType === "back_forward" && hist.stack[hist.i - 1] === here) hist.i -= 1;
  else if (navType === "back_forward" && hist.stack[hist.i + 1] === here) hist.i += 1;
  else if (navType === "reload" && hist.stack[hist.i] === here) { /* same entry */ }
  else { hist.stack = hist.stack.slice(0, hist.i + 1); hist.stack.push(here); hist.i = hist.stack.length - 1; }
  const save = () => { try { window.name = KEY + JSON.stringify(hist); } catch (e) { /* ignore */ } };
  save();
  const where = () => ({ path: path(), canBack: hist.i > 0, canForward: hist.i < hist.stack.length - 1 });
```

## Target

1. **The place is kept.** The preview writes where it is scrolled to into the same `window.name` state, 150ms
   after each scroll (`hist.at = {path, x, y}`). A page that loads takes that note out (so a page that is never
   scrolled is at its top). When the admin itself loaded the same page again, it answers the page's `hc:ready`
   with one new message, `{type: "hc:scroll-back"}`, and the preview scrolls to the note **at once**
   (`behavior: "instant"`, which also overrides a site's own `scroll-behavior: smooth`). Not when the path
   changed, not when the person followed a link or typed an address: only `reloadFrames()` asks. This is not
   motion, so it also happens under reduced motion. Only the draft preview does this: the live pane of the
   side-by-side view is the live site, which runs no script of ours, and it still starts at its top.
2. **The swap is softened.** `reloadFrames()` marks the stage `reloading`; the frames area dips to `opacity: .6`
   over 120ms and returns over 180ms, both on `var(--ease)`, when the page answers `hc:ready` (or, for a page
   that cannot answer, when a frame fires `load`). A CSS transition, so a second reload mid-dip retargets instead
   of restarting. Under reduced motion there is no dip at all.
3. **Deliberately not done:** a true crossfade from the old page to the new one would need a second, hidden
   iframe that loads the new page and then changes places with the first. That doubles the preview's wiring (two
   frames to message, select in and measure) for a 200ms effect; the dip is the whole softening.

```css
/* target: src/web/admin.css, a new block right after the line that begins
   `:root:has(.stage:is(.w-tablet, .w-mobile, .v-split))::view-transition-old(stage)` */
/* The preview loaded again after a change dims a little while the new page comes and lights up when it is
   there, so the swap is not a hard cut on a fully lit page. admin.js marks the stage (`reloading`) from the
   reload until the page answers. */
@media (prefers-reduced-motion: no-preference) {
  .frames { transition: opacity .18s var(--ease); }
  .stage.reloading .frames { opacity: .6; transition-duration: .12s; }
}
```

## Repo conventions to follow

- Tokens are in `src/web/admin.css` `:root`; `--ease: cubic-bezier(.23, 1, .32, 1)` is the curve for anything
  entering, leaving or answering. Motion sits inside `@media (prefers-reduced-motion: no-preference) { … }`
  (exemplar: the block at `src/web/admin.css:1099`).
- Messages between the two documents are `{type: "hc:…"}` objects; the admin sends with `post(msg)`
  (`src/web/admin.js:815`), the preview handles them in its one `message` listener (`src/web/preview.js:613`) and
  lists every message in the comment at the top of the file. Add the new one there.
- The preview already scrolls without motion where it must: `scrollTo(sx, sy)` in `placeAt`
  (`src/web/preview.js:496`).
- Comments are plain English sentences in the present tense that say what the thing does for the person and why.
  No user-visible text is added.

## Steps

1. `src/web/preview.js`, the header comment: change the line
   `//                   {type:"hc:style", src, prop, value} {type:"hc:deselect"} {type:"hc:edit", src}` to
   `//                   {type:"hc:style", src, prop, value} {type:"hc:deselect"} {type:"hc:edit", src} {type:"hc:scroll-back"}`.
2. Same file, in the history block quoted above: between the line that begins
   `else { hist.stack = hist.stack.slice(0, hist.i + 1);` and the line `const save = () => {`, insert

```js
  // Where the page shown before this one was scrolled to (noted below, a moment after each scroll). The note is
  // taken out of what is kept: a page that is never scrolled is at its top.
  const leftAt = hist.at;
  delete hist.at;
```

   and directly after the line that begins `const where = () =>`, insert

```js
  let scrollNoted = 0;
  const noteScroll = () => {
    clearTimeout(scrollNoted);
    scrollNoted = setTimeout(() => { hist.at = { path: path(), x: scrollX, y: scrollY }; save(); }, 150);
  };
  // The admin loaded this same page again itself, after a change (hc:scroll-back): back to where it was scrolled
  // to, at once, so the page looks as if it had never left. A page still loading its pictures may not be that
  // long yet: once more when it is, unless the person has scrolled since.
  const scrollBack = () => {
    if (!leftAt || typeof leftAt.path !== "string" || leftAt.path.split("#")[0] !== path().split("#")[0]) return;
    const go = () => scrollTo({ left: Number(leftAt.x) || 0, top: Number(leftAt.y) || 0, behavior: "instant" });
    go();
    hist.at = leftAt;
    save();
    const got = scrollY;
    if (Math.abs(got - (Number(leftAt.y) || 0)) > 1 && document.readyState !== "complete") {
      window.addEventListener("load", () => { if (Math.abs(scrollY - got) <= 1) go(); }, { once: true });
    }
  };
```

3. Same file, in the `message` listener: directly after the line that begins
   `else if (m.type === "hc:place" && typeof m.src === "string") placeAt(` insert

```js
    else if (m.type === "hc:scroll-back") scrollBack();
```

4. Same file, in `start()`: directly after `window.addEventListener("resize", redraw);` insert

```js
    window.addEventListener("scroll", noteScroll, { passive: true });
```

5. `src/web/admin.js`: replace `function reloadFrames() { … }` (quoted above; keep the two comment lines over it)
   with

```js
// The page comes back where it was scrolled to (`keepAt`: the preview is asked once it is ready), and the
// preview dims a little until then (`reloading`, admin.css) so the swap is not a hard cut.
let keepAt = null; // the address being loaded again
const lit = () => stage?.classList.remove('reloading');
function reloadFrames() {
  const path = (page.path || stage?.dataset.path || '/').split('#')[0];
  keepAt = path;
  stage?.classList.add('reloading');
  for (const f of $$('[data-frame]')) {
    // Whatever comes back, even a page that cannot answer, ends the dimming.
    f.addEventListener('load', lit, { once: true });
    f.src = (f.dataset.frame === 'live' ? liveBase : previewBase) + path;
  }
}
```

6. Same file, in the first `window.addEventListener('message', …)` listener (the one whose first branch is
   `if (m.type === 'hc:navigated') {`): change

```js
  } else if (m.type === 'hc:ready') {
    setPage(m.path);
```

   to

```js
  } else if (m.type === 'hc:ready') {
    setPage(m.path);
    lit();
    // Loaded again by this page, the same page goes back where it was scrolled to; any other starts at its top.
    if (keepAt != null && String(m.path).split('#')[0] === keepAt) post({ type: 'hc:scroll-back' });
    keepAt = null;
```

   Leave the rest of that branch as it is.
7. `src/web/admin.css`: add the block from Target right after the line that begins
   `:root:has(.stage:is(.w-tablet, .w-mobile, .v-split))::view-transition-old(stage)`.

## Boundaries

- Do NOT add a second iframe or change the markup in `src/web/templates/home.html`.
- Do NOT change `navTo`, the history (`hist.stack`, `hist.i`, `where()`), `hc:ready`'s fields, or the callers of
  `reloadFrames()`. Do NOT touch `draw`, `redraw` or the drag code in `preview.js` (plan 005 owns them); the
  scroll listener added here is a separate line and does not replace the existing one.
- Do NOT make the scroll smooth, and do NOT restore it for a page the person navigated to.
- Do NOT add dependencies. If a step does not match the code you find, STOP and report instead of improvising.

## Verification

- **Mechanical**, from the repository root:
  - `node --check src/web/admin.js` and `node --check src/web/preview.js` print nothing.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome on a page long enough to scroll.
  - Scroll the preview to the middle, click an element and press Cmd/Ctrl+D (a copy is made and the preview is
    loaded again). The preview dims slightly, comes back, and shows the same part of the page: it never shows
    the top first and never glides there. Take the copy back in the hand-edits menu: the place is kept again.
  - Ask the assistant for a small change while scrolled down: the same when its turn ends.
  - DevTools → Animations panel at 10%: the dip to 60% takes about 1.2s, the return about 1.8s, starting fast and
    settling; the page behind never goes blank or grey longer than the load itself.
  - Do the Cmd/Ctrl+D twice in quick succession: the dimming goes down and up once more from where it is, with no
    jump back to full brightness in between.
  - Scroll down, then click a link in the preview to another page, and type another address in the address bar:
    both open at the top, with no dimming.
  - Scroll down on a page, click a link in the preview that leads to that same page (its own entry in the site's
    navigation): it opens at the top. Without scrolling, press Cmd/Ctrl+D on an element there: the page stays at
    the top (the old note is not used).
  - If a site whose own CSS says `html { scroll-behavior: smooth; }` is at hand, repeat the first check on it:
    the place is still restored at once, not by gliding.
  - Side by side: the draft pane keeps its place; the live pane starts at its top (expected, see Target 1).
  - Rendering → "Emulate CSS prefers-reduced-motion: reduce": no dimming at all; the place is still kept.
- **Done when**: a reload by the admin shows the same part of the same page with one short dip in brightness, a
  navigation starts at the top with none, and reduced motion keeps the place without the dip.
