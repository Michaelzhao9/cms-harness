# 006 — Resizing the window measures once and writes once

- **Status**: DONE (executed 2026-12-01: cee109a)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: MEDIUM
- **Category**: Performance
- **Estimated scope**: 1 file (`src/web/admin.js`), about 30 changed lines

## Problem

Dragging the window's edge (or folding the sidebar, or changing the chat's size) resizes the workbench's stage on
every frame. Two things then do more work than a frame has room for, and the preview stutters while it resizes.

1. `fitFrames()` measures a pane and writes its styles inside the same loop. Side by side (草稿 and 线上) there are
   two previews: the second pane's `clientWidth` is read after the first one's styles were written, so the browser
   lays the page out a second time in the middle of the loop.

```js
// src/web/admin.js:1332-1352 — current
let frameScale = 1;
function fitFrames() {
  frameScale = 1;
  for (const f of $$('.preview')) {
    const box = f.parentElement;
    const fit = stage.classList.contains('w-desktop') && box.clientWidth < DESKTOP;
    const s = fit ? box.clientWidth / DESKTOP : 1;
    f.style.flex = fit ? 'none' : '';
    f.style.width = fit ? `${DESKTOP}px` : '';
    f.style.height = fit ? `${box.clientHeight / s}px` : '';
    f.style.transform = fit ? `scale(${s})` : '';
    f.style.transformOrigin = fit ? '0 0' : '';
    box.style.overflow = fit ? 'hidden' : '';
    box.style.justifyContent = fit ? 'flex-start' : '';
    if (f === frame) frameScale = s;
  }
}
if (stage) {
  fitFrames();
  new ResizeObserver(fitFrames).observe(stage);
}
```

2. `placeBar()` is bound straight to the window's `resize` event, which can fire several times between two frames.
   Each call measures the frame, the stage and the bar itself (`offsetHeight`, `offsetWidth`), although the bar's
   size only changes when its buttons do. It also runs before `fitFrames()` of the same frame (a `resize` event
   comes before a `ResizeObserver`), so it works with the scale of the frame before.

```js
// src/web/admin.js:1354-1367 — current
function placeBar() {
  if (!cbar || !csel || !frame) return;
  const fr = frame.getBoundingClientRect();
  const st = stage.getBoundingClientRect();
  const s = frameScale;
  const r = { x: csel.rect.x * s, y: csel.rect.y * s, w: csel.rect.w * s, h: csel.rect.h * s };
  const h = cbar.offsetHeight || 40;
  const w = cbar.offsetWidth || 420;
  let top = fr.top - st.top + r.y - h - 14;
  if (top < 8) top = fr.top - st.top + r.y + r.h + 40;
  const left = Math.max(8, Math.min(fr.left - st.left + r.x - 4, st.width - w - 8));
  cbar.style.top = `${Math.round(top)}px`;
  cbar.style.left = `${Math.round(left)}px`;
}
```

```js
// src/web/admin.js:1466 — current
  window.addEventListener('resize', placeBar);
```

## Target

No motion is added, removed or retimed: the same things end up in the same places, with one measuring pass and
one writing pass per frame. (So there is nothing to gate for reduced motion.)

```js
// target: fitFrames
let frameScale = 1;
let barQueued = false; // the bar is waiting to be put in place in the next frame (placeBarSoon)
function fitFrames() {
  frameScale = 1;
  const desktop = stage.classList.contains('w-desktop');
  // Every pane is measured before any is changed: a write between two measurements would make the browser lay
  // the page out again for the second preview of a side-by-side view.
  const panes = $$('.preview').map((f) => ({ f, box: f.parentElement, w: f.parentElement.clientWidth, h: f.parentElement.clientHeight }));
  for (const { f, box, w, h } of panes) {
    const fit = desktop && w < DESKTOP;
    const s = fit ? w / DESKTOP : 1;
    f.style.flex = fit ? 'none' : '';
    f.style.width = fit ? `${DESKTOP}px` : '';
    f.style.height = fit ? `${h / s}px` : '';
    f.style.transform = fit ? `scale(${s})` : '';
    f.style.transformOrigin = fit ? '0 0' : '';
    box.style.overflow = fit ? 'hidden' : '';
    box.style.justifyContent = fit ? 'flex-start' : '';
    if (f === frame) frameScale = s;
  }
  // The bar over the selected element sits by the scale just set.
  placeBarSoon();
}
```

```js
// target: placeBar and its once-a-frame caller
// The bar's own width and height. They change only when what it holds does (fillBar), so they are measured once
// after that and not at every move.
let barSize = null;
function placeBar() {
  if (!cbar || !csel || !frame) return;
  if (!barSize && !cbar.hidden) barSize = { w: cbar.offsetWidth, h: cbar.offsetHeight };
  const fr = frame.getBoundingClientRect();
  const st = stage.getBoundingClientRect();
  const s = frameScale;
  const r = { x: csel.rect.x * s, y: csel.rect.y * s, w: csel.rect.w * s, h: csel.rect.h * s };
  const h = barSize?.h || 40;
  const w = barSize?.w || 420;
  let top = fr.top - st.top + r.y - h - 14;
  if (top < 8) top = fr.top - st.top + r.y + r.h + 40;
  const left = Math.max(8, Math.min(fr.left - st.left + r.x - 4, st.width - w - 8));
  cbar.style.top = `${Math.round(top)}px`;
  cbar.style.left = `${Math.round(left)}px`;
}

/** Puts the bar in place once, in the next frame, however many times it is asked before then: a window being
 * resized reports several sizes between two frames. */
function placeBarSoon() {
  if (barQueued) return;
  barQueued = true;
  requestAnimationFrame(() => {
    barQueued = false;
    placeBar();
  });
}
```

```js
// target: the resize listener
  window.addEventListener('resize', placeBarSoon);
```

```js
// target: fillBar's first line (the only place the bar's content changes)
function fillBar() {
  barSize = null;
  const s = csel.style;
```

The cache is thrown away in exactly one place, `fillBar()`: it is the only code that changes a button's text or
shows and hides buttons of the bar (`[data-c-tier]`, `[data-c-scope]`, `[data-c-image]`, `[data-c-linkmenu]`,
`[data-c-reset]`), and it ends with `placeBar()`. A size is never cached while the bar is hidden (it would be 0),
so the first `placeBar()` after `cbar.hidden = false` measures. The bar's popups are out of flow and do not change
its size. The direct `placeBar()` calls on `hc:select` and `hc:rect` stay direct: they are one per message.

## Repo conventions to follow

- Plain ES module, no build step; helpers `$`, `$$` (`$$` returns an array) are at the top of `admin.js`.
- Comments are plain English sentences in the present tense that say what the thing does and why; doc comments
  use `/** … */` as on `canvasInfo` (`src/web/admin.js:1406`). No commented-out code, no TODOs.
- Exemplar of a once-a-frame guard in this codebase: `redraw` in `src/web/preview.js:166-171`
  (`let queued = false; … if (queued) return; queued = true; requestAnimationFrame(…)`).
- The name `placing` is already taken further down the file (`let placing = null`, the pen): use `barQueued`.

## Steps

1. `src/web/admin.js`: replace `let frameScale = 1;` and `function fitFrames() { … }` (quoted above) with the
   target. `let barQueued = false;` must stand there, above the block
   `if (stage) { fitFrames(); new ResizeObserver(fitFrames).observe(stage); }`: that block runs `fitFrames()` while
   the file is still loading, and `placeBarSoon()` reads `barQueued` then (declared lower down it would throw
   "Cannot access 'barQueued' before initialization"). The `if (stage) { … }` block itself stays as it is.
2. Replace `function placeBar() { … }` (quoted above) with the target `barSize`, `placeBar` and `placeBarSoon`.
3. In `function fillBar() {`, add `barSize = null;` as the first statement, before `const s = csel.style;`.
4. Replace `window.addEventListener('resize', placeBar);` with `window.addEventListener('resize', placeBarSoon);`.
5. Leave every other `placeBar()` call (`fillBar`, `hc:select`, `hc:rect`) unchanged.

## Boundaries

- Do NOT touch `src/web/preview.js` (plan 005 owns the preview's own drawing), `admin.css`, or the templates.
- Do NOT change what `fitFrames` or `placeBar` compute: the same numbers, read and written in a different order.
- Do NOT add dependencies.
- If the quoted code is not found as written, STOP and report instead of improvising.

## Verification

- **Mechanical**, from the repository root:
  - `node --check src/web/admin.js` prints nothing.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome.
  - Desktop width, window narrower than the preview needs (the preview is drawn scaled down): select an element,
    then drag the window's edge slowly and quickly. The bar stays on its element the whole way and is exactly on
    it when you let go. Select a short element at the very top: the bar is under it, as before.
  - Press the side-by-side button, make the window narrow: both previews are scaled by the same amount and fill
    their panes, as before.
  - Tablet and phone widths: the preview keeps its real width in the middle, as before.
  - Change the bar's content (press 所有宽度 to toggle the tier button's text): the bar still stops 8px from the
    stage's right edge when the element is far right (the cached size was thrown away).
  - DevTools → Performance: record 3 seconds of dragging the window's edge in the side-by-side view with nothing
    selected, then 3 seconds in the draft view with an element selected. In the flame chart, `fitFrames` holds
    no purple "Layout" between its statements and carries no "Forced reflow" warning for the second pane;
    `placeBar` appears at most once per frame.
  - This plan has no motion of its own: with "Emulate CSS prefers-reduced-motion: reduce" everything above is
    identical.
- **Done when**: resizing shows the same layout as before, the bar is on its element at rest, and the recording
  shows one read pass and one write pass in `fitFrames` and one `placeBar` per frame.
