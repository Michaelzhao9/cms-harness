# 005 — The preview's overlay moves its boxes instead of rebuilding them

- **Status**: DONE (executed 2026-12-01: aefad26, 71236e1; a second commit keeps the selection after a resize (found in review))
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: HIGH
- **Category**: Performance
- **Estimated scope**: 2 files (`src/web/preview.js`, `src/web/preview.css`), about 170 changed lines

## Problem

`src/web/preview.js` runs inside the site-preview iframe and draws the selection box, its 8 handles, the size
label, change rings, the hover box, guides and picked boxes into `#hc-overlay`. Dragging an element, scrolling
with something selected and typing into a text are the moments a person watches most closely, and each of them
does far more work per frame than it needs.

1. `draw()` throws every node away and builds it again, measuring and writing in turn (a write between two
   measurements forces a layout), and places boxes with `left/top/width/height`:

```js
// src/web/preview.js:85-90 and 92-98 — current (the whole function runs to line 165; replaced in step 2)
  const place = (node, box, pad) => {
    node.style.left = (box.left - pad) + "px";
    node.style.top = (box.top - pad) + "px";
    node.style.width = (box.width + pad * 2) + "px";
    node.style.height = (box.height + pad * 2) + "px";
  };

  const draw = () => {
    const list = marks();
    // A page that moves by itself (an animation, a ticker) brings us here every frame: with nothing to outline
    // and nothing outlined, that is all that happens.
    if (!list.length && !overlay.firstChild && !(picking && hovered) && !(sel && sel.isConnected) && !guides.length && !picked.length) return;
    overlay.textContent = "";
    for (const el of list) {
```

   It runs on every pointermove of a drag, every scroll, every resize, every DOM change including each keystroke
   (`characterData: true`), and each run also measures the selection once more for the admin (`reportRect()` →
   `rectOfSel()`) and re-arms the layout checks:

```js
// src/web/preview.js:166-171 — current
  let queued = false;
  const redraw = () => {
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => { queued = false; draw(); checkSoon(); });
  };
```

```js
// src/web/preview.js:253-259 — current
  let lastRect = "";
  function reportRect() {
    if (!sel) return;
    const r = rectOfSel();
    const key = [r.x, r.y, r.w, r.h].map(Math.round).join(",");
    if (key !== lastRect) { lastRect = key; send({ type: "hc:rect", rect: r }); }
  }
```

```js
// src/web/preview.js:656-659 — current (inside start())
    window.addEventListener("scroll", redraw, true);
    window.addEventListener("resize", redraw);
    if (document.body) new MutationObserver(redraw).observe(document.body, { childList: true, subtree: true, characterData: true });
    if (window.ResizeObserver) new ResizeObserver(redraw).observe(document.documentElement);
```

2. A drag writes the element's style on every pointermove (several can arrive between two frames), up to five
   times each, and every write looks the template's elements up again:

```js
// src/web/preview.js:379 — current
  const setProp = (el, prop, v) => { for (const e of sameAs(el)) e.style.setProperty(prop, v, "important"); };
```

```js
// src/web/preview.js:422-447 — current (the end of the pointermove listener)
    if (!drag) return;
    e.preventDefault();
    let dx = e.clientX - drag.x0, dy = e.clientY - drag.y0;
    if (drag.kind === "move") {
      const r = drag.rect0;
      // Alt turns snapping off.
      const sx = e.altKey ? null : nearest([r.left + dx, r.left + r.width / 2 + dx, r.right + dx], drag.lines.xs);
      const sy = e.altKey ? null : nearest([r.top + dy, r.top + r.height / 2 + dy, r.bottom + dy], drag.lines.ys);
      if (sx) dx += sx.d;
      if (sy) dy += sy.d;
      guides = [sx && { x: sx.at }, sy && { y: sy.at }].filter(Boolean);
      setProp(drag.el, "translate", `${Math.round(drag.t0[0] + dx)}px ${Math.round(drag.t0[1] + dy)}px`);
    } else {
      const d = drag.dir;
      const w = d.includes("e") ? drag.w0 + dx : d.includes("w") ? drag.w0 - dx : null;
      const h = d.includes("s") ? drag.h0 + dy : d.includes("n") ? drag.h0 - dy : null;
      setProp(drag.el, "box-sizing", "border-box");
      if (w != null) { drag.w = Math.max(8, Math.round(w)); setProp(drag.el, "width", drag.w + "px"); setProp(drag.el, "max-width", "none"); }
      if (h != null) { drag.h = Math.max(8, Math.round(h)); setProp(drag.el, "height", drag.h + "px"); }
      // Pulling a left or top handle keeps the opposite edge where it was.
      const tx = drag.t0[0] + (d.includes("w") && drag.w ? drag.w0 - drag.w : 0);
      const ty = drag.t0[1] + (d.includes("n") && drag.h ? drag.h0 - drag.h : 0);
      if (tx !== drag.t0[0] || ty !== drag.t0[1]) setProp(drag.el, "translate", `${Math.round(tx)}px ${Math.round(ty)}px`);
    }
    redraw();
  }, true);
```

3. A gesture the browser takes over does not put the element back as it was: a resize leaves `width`/`height` in
   px with `!important` (plus `box-sizing`, `max-width`, `translate`) where the element had no inline size before.

```js
// src/web/preview.js:468-480 — current
  document.addEventListener("pointercancel", () => {
    // Back to where it was when the gesture began.
    if (drag) {
      setProp(drag.el, "translate", `${drag.t0[0]}px ${drag.t0[1]}px`);
      if (drag.kind === "size" && drag.w != null) setProp(drag.el, "width", drag.w0 + "px");
      if (drag.kind === "size" && drag.h != null) setProp(drag.el, "height", drag.h0 + "px");
    }
    press = null;
    drag = null;
    guides = [];
    document.documentElement.classList.remove("hc-dragging");
    redraw();
  }, true);
```

4. The ring's hover transition can never run, because the ring is a new node on every draw:

```css
/* src/web/preview.css:4-5 — current */
#hc-overlay .hc-box { position: absolute; border-radius: 4px; box-shadow: 0 0 0 1px var(--mark); opacity: .35;
  transition: opacity .12s ease, box-shadow .12s ease; }
```

## Target

- (a) The overlay's nodes persist. Fixed nodes: the hover box, the selection box, 8 handles, the size label, two
  guides. Pools that grow and shrink: one ring and one dot per marked element (keyed by the element: two elements
  can carry the same change number), one box per other element of the selected one's template line, one per
  picked element. A node is moved with `transform: translate3d(x, y, 0)` from the overlay's corner; width and
  height are written only when they changed; a node not needed is `hidden`.
- (b) `draw()` measures everything first and writes after. The admin's rect comes from that same measurement.
- (c) During a drag the pointermove listener only stores where the pointer is; the frame's one `requestAnimationFrame`
  applies it once, to the list of template elements found when the drag began.
- (d) Scrolling alone no longer re-arms the layout checks. `characterData` STAYS on the body observer: while a
  text is edited the selection box is still drawn (`if (sel && sel.isConnected)` runs with `editing` set; only the
  handles and size label are left out) and the admin's bar still follows `hc:rect`, so the box must follow text
  that grows; for an inline element (a `<span>`, an `<a>`) a text mutation is the only signal there is. What
  changes is the cost of each keystroke: one measuring pass and a few transform writes instead of a rebuild.
- (e) `pointercancel` puts back exactly what each element's inline style held when the gesture began (value and
  priority of `translate`, `width`, `height`, `max-width`, `box-sizing`), and removes what was not there.
- The ring's fade to its active look now runs: `.14s ease`, the admin's `--fast` written out (this is another
  document and cannot read the token). It is a colour and opacity change, so it stays under reduced motion; the
  transforms are positions that follow the page, not animation. Nothing else is animated, and nothing is gated.

The complete code is in the steps.

## Repo conventions to follow

- `preview.js` is one IIFE in plain ES2020 with double quotes and two-space indent; helpers are small `const`
  arrows with a comment above saying what they do for the person, in the present tense (see `rectOf`,
  `src/web/preview.js:78`). No commented-out code, no TODOs.
- Once-a-frame drawing already exists: `redraw` (`src/web/preview.js:166`). Extend it; do not add a second
  `requestAnimationFrame` loop.
- `preview.css` cannot read the admin's tokens: a value is written out with a comment naming the token it mirrors.
- The handles are found by `e.target.closest(".hc-handle")` and read by `handle.dataset.dir`
  (`src/web/preview.js:405-409`): the class and `data-dir` must stay.

## Steps

1. `src/web/preview.js`: delete the `place` helper (quoted in Problem 1) and put this in its place, directly above
   `const draw`:

```js
  // The overlay's boxes are made once and kept: a draw moves them, and makes or takes away only what came or
  // went. A box is moved by transform, which costs the page no layout, and its size is written only when it
  // changed. So a drag or a scroll with something selected rebuilds nothing, and a ring can fade to its active look.
  const make = (cls) => {
    const node = document.createElement("div");
    node.className = cls;
    node.hidden = true;
    return overlay.appendChild(node);
  };
  const put = (node, x, y, w, h) => {
    const at = `translate3d(${x}px, ${y}px, 0)`;
    if (node.hcAt !== at) { node.hcAt = at; node.style.transform = at; }
    const size = w == null ? "" : w + " " + h;
    if (size && node.hcSize !== size) { node.hcSize = size; node.style.width = w + "px"; node.style.height = h + "px"; }
    node.hidden = false;
  };
  // As many boxes of one kind as there are things to outline.
  const fit = (pool, n, cls) => {
    while (pool.length < n) pool.push(make(cls));
    while (pool.length > n) pool.pop().remove();
  };
  const rings = new Map(); // a marked element -> its ring and its dot (two elements can carry one change number)
  const hoverBox = make("hc-hover");
  const sames = []; // boxes for the other elements from the selected one's template line
  const selBox = make("hc-sel");
  const SPOTS = [[0, 0], [.5, 0], [1, 0], [0, .5], [1, .5], [0, 1], [.5, 1], [1, 1]];
  const handles = SPOTS.map(([x, y]) => {
    const h = make("hc-handle");
    h.dataset.dir = (y === 0 ? "n" : y === 1 ? "s" : "") + (x === 0 ? "w" : x === 1 ? "e" : "");
    return h;
  });
  const sizeTag = make("hc-size");
  const guideX = make("hc-guide v"), guideY = make("hc-guide h");
  const pickedBoxes = [];
  let drawn = false; // something is outlined now
```

2. Replace the whole `const draw = () => { … };` (from `const draw = () => {` to the `};` just above
   `let queued = false;`) and the `redraw` that follows it (quoted in Problem 1) with:

```js
  const draw = () => {
    const list = marks();
    const hov = picking && hovered ? hovered : null;
    const on = sel && sel.isConnected ? sel : null;
    // A page that moves by itself (an animation, a ticker) brings us here every frame: with nothing to outline
    // and nothing outlined, that is all that happens.
    if (!list.length && !drawn && !hov && !on && !guides.length && !picked.length) return;

    // Everything is measured first and written after: a write between two measurements makes the browser lay
    // the page out again for the second.
    const markRects = list.map(rectOf);
    const hovRect = hov && hov.getBoundingClientRect();
    // While it is dragged, the selected element's template line is the list found when the drag began.
    const others = on ? (drag && drag.el === on ? drag.same : Array.from(sameAs(on))).filter((el) => el !== on) : [];
    const otherRects = others.map((el) => el.getBoundingClientRect());
    const b = on && on.getBoundingClientRect();
    const pickedRects = picked.map((el) => el.getBoundingClientRect());

    const live = new Set();
    list.forEach((el, i) => {
      const box = markRects[i];
      if (!box.width && !box.height) return;
      live.add(el);
      let m = rings.get(el);
      if (!m) rings.set(el, (m = { ring: make("hc-box"), tip: make("hc-dot") }));
      const n = Number(el.dataset.hcChange);
      const active = n === selected || n === pointed;
      m.ring.classList.toggle("active", active);
      put(m.ring, box.left - 2, box.top - 2, box.width + 4, box.height + 4);
      const cls = active ? "hc-pin" : "hc-dot", text = active ? String(n) : "";
      if (m.tip.className !== cls) m.tip.className = cls;
      if (m.tip.textContent !== text) m.tip.textContent = text;
      put(m.tip, box.left - 2, box.top - 2);
    });
    for (const [el, m] of rings) {
      if (live.has(el)) continue;
      m.ring.remove();
      m.tip.remove();
      rings.delete(el);
    }

    if (hov) put(hoverBox, hovRect.left, hovRect.top, hovRect.width, hovRect.height);
    else hoverBox.hidden = true;

    fit(sames, others.length, "hc-same");
    otherRects.forEach((r, i) => put(sames[i], r.left, r.top, r.width, r.height));

    // A text being edited keeps its box and loses the handles and the size.
    const grips = !!on && !editing;
    if (on) {
      selBox.classList.toggle("shared", sharedSel);
      overlay.classList.toggle("hc-shared", sharedSel);
      put(selBox, b.left - 3, b.top - 3, b.width + 6, b.height + 6);
    } else selBox.hidden = true;
    handles.forEach((h, i) => {
      if (grips) put(h, b.left - 3 + (b.width + 6) * SPOTS[i][0], b.top - 3 + (b.height + 6) * SPOTS[i][1]);
      else h.hidden = true;
    });
    if (grips) {
      const text = Math.round(b.width) + " × " + Math.round(b.height);
      if (sizeTag.textContent !== text) sizeTag.textContent = text;
      put(sizeTag, b.left + b.width / 2, b.bottom + 12);
    } else sizeTag.hidden = true;

    const gx = guides.find((g) => g.x != null), gy = guides.find((g) => g.y != null);
    if (gx) put(guideX, gx.x, 0);
    else guideX.hidden = true;
    if (gy) put(guideY, 0, gy.y);
    else guideY.hidden = true;

    fit(pickedBoxes, picked.length, "hc-picked");
    pickedRects.forEach((r, i) => put(pickedBoxes[i], r.left, r.top, r.width, r.height));

    drawn = live.size > 0 || !!hov || !!on || guides.length > 0 || picked.length > 0;
    if (on) reportRect(b);
  };
  let queued = false;
  let recheck = false; // something other than the scroll position changed since the checks last ran
  // One draw per frame, however often it is asked. `quiet` is `true` only from the scroll listener: the page only
  // scrolled, so what the checks measure is as it was and they are not run again for it.
  const redraw = (quiet) => {
    if (quiet !== true) recheck = true;
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => {
      queued = false;
      applyDrag();
      draw();
      if (recheck) { recheck = false; checkSoon(); }
    });
  };
```

   (`redraw` is also handed straight to listeners and observers, which call it with an event or a list of records:
   that is why the test is `quiet !== true`.)

3. Replace `reportRect` (quoted in Problem 1; keep the `let lastRect = "";` line above it and `rectOfSel` above
   that, which `select()` still uses) with:

```js
  // `b` is the selection's box as draw() has just measured it: it is not measured a second time.
  function reportRect(b) {
    if (!sel) return;
    const key = [b.left, b.top, b.width, b.height].map(Math.round).join(",");
    if (key !== lastRect) { lastRect = key; send({ type: "hc:rect", rect: { x: b.left, y: b.top, w: b.width, h: b.height } }); }
  }
```

4. Replace the `setProp` line (quoted in Problem 2) with:

```js
  const setAll = (els, prop, v) => { for (const e of els) e.style.setProperty(prop, v, "important"); };
  const setProp = (el, prop, v) => setAll(sameAs(el), prop, v);
  // What a drag writes into an element's own style, and what stood there before it began (value and priority):
  // a gesture that is called off puts exactly that back, and takes off what was not there.
  const DRAGGED = ["translate", "width", "height", "max-width", "box-sizing"];
  const inlineOf = (els) => els.map((e) => DRAGGED.map((p) => [e.style.getPropertyValue(p), e.style.getPropertyPriority(p)]));
  const restore = (els, was) => els.forEach((e, i) => DRAGGED.forEach((p, k) => {
    if (was[i][k][0]) e.style.setProperty(p, was[i][k][0], was[i][k][1]);
    else e.style.removeProperty(p);
  }));
  // The pointer may report several times between two frames: only where it is when the frame is drawn is
  // written, once, to the elements found when the drag began (redraw runs this before it draws).
  function applyDrag() {
    const d = drag;
    if (!d || !d.at) return;
    const { x, y, alt } = d.at;
    d.at = null;
    let dx = x - d.x0, dy = y - d.y0;
    if (d.kind === "move") {
      const r = d.rect0;
      // Alt turns snapping off.
      const sx = alt ? null : nearest([r.left + dx, r.left + r.width / 2 + dx, r.right + dx], d.lines.xs);
      const sy = alt ? null : nearest([r.top + dy, r.top + r.height / 2 + dy, r.bottom + dy], d.lines.ys);
      if (sx) dx += sx.d;
      if (sy) dy += sy.d;
      guides = [sx && { x: sx.at }, sy && { y: sy.at }].filter(Boolean);
      setAll(d.same, "translate", `${Math.round(d.t0[0] + dx)}px ${Math.round(d.t0[1] + dy)}px`);
    } else {
      const dir = d.dir;
      const w = dir.includes("e") ? d.w0 + dx : dir.includes("w") ? d.w0 - dx : null;
      const h = dir.includes("s") ? d.h0 + dy : dir.includes("n") ? d.h0 - dy : null;
      // Said once for the whole drag: these two do not change from frame to frame.
      if (!d.began) {
        d.began = true;
        setAll(d.same, "box-sizing", "border-box");
        if (w != null) setAll(d.same, "max-width", "none");
      }
      if (w != null) { d.w = Math.max(8, Math.round(w)); setAll(d.same, "width", d.w + "px"); }
      if (h != null) { d.h = Math.max(8, Math.round(h)); setAll(d.same, "height", d.h + "px"); }
      // Pulling a left or top handle keeps the opposite edge where it was.
      const tx = d.t0[0] + (dir.includes("w") && d.w ? d.w0 - d.w : 0);
      const ty = d.t0[1] + (dir.includes("n") && d.h ? d.h0 - d.h : 0);
      if (tx !== d.t0[0] || ty !== d.t0[1]) setAll(d.same, "translate", `${Math.round(tx)}px ${Math.round(ty)}px`);
    }
  }
```

   Also change the comment on `let drag` from
   `// {kind: "move"|"size", el, x0, y0, t0, w0, h0, dir, rect0, lines}` to
   `// {kind: "move"|"size", el, same, was, at, x0, y0, t0, w0, h0, dir, rect0, lines}`.

5. In the `pointerdown` listener, replace

```js
      const b = sel.getBoundingClientRect();
      drag = { kind: "size", el: sel, dir: handle.dataset.dir, x0: e.clientX, y0: e.clientY, t0: getT(sel), w0: b.width, h0: b.height };
```

   with

```js
      const b = sel.getBoundingClientRect();
      const same = Array.from(sameAs(sel));
      drag = { kind: "size", el: sel, same, was: inlineOf(same), dir: handle.dataset.dir, x0: e.clientX, y0: e.clientY, t0: getT(sel), w0: b.width, h0: b.height };
```

6. Replace the whole `pointermove` listener (it starts `document.addEventListener("pointermove", (e) => {` and
   ends with the block quoted in Problem 2) with:

```js
  document.addEventListener("pointermove", (e) => {
    if (press && !drag && press.el && Math.hypot(e.clientX - press.x, e.clientY - press.y) > MOVE) {
      const el = press.el;
      select(el);
      const same = Array.from(sameAs(el));
      drag = { kind: "move", el, same, was: inlineOf(same), x0: press.x, y0: press.y, t0: getT(el), rect0: el.getBoundingClientRect(), lines: snapLines(el) };
      document.documentElement.classList.add("hc-dragging");
    }
    if (!drag) return;
    e.preventDefault();
    // Where the pointer is now; the next frame moves the element there (applyDrag).
    drag.at = { x: e.clientX, y: e.clientY, alt: e.altKey };
    redraw();
  }, true);
```

7. In the `pointerup` listener, change

```js
    if (drag) {
      const d = drag;
```

   to

```js
    if (drag) {
      // The last place the pointer reported is where the element is left.
      applyDrag();
      const d = drag;
```

   and leave the rest of that listener as it is (`guides = [];` still comes after, and clears what `applyDrag` set).

8. Replace the `pointercancel` listener (quoted in Problem 3, including the comment line above it) with:

```js
  // A gesture the browser takes over (scrolling, a system gesture) ends ours without a save.
  document.addEventListener("pointercancel", () => {
    // Back to exactly what it was when the gesture began.
    if (drag) restore(drag.same, drag.was);
    press = null;
    drag = null;
    guides = [];
    document.documentElement.classList.remove("hc-dragging");
    redraw();
  }, true);
```

9. In `start()`, change `window.addEventListener("scroll", redraw, true);` to
   `window.addEventListener("scroll", () => redraw(true), true);`. The three lines after it (resize, the
   `MutationObserver` with `characterData: true`, the `ResizeObserver`) stay exactly as they are.

10. `src/web/preview.css`: directly under the line
    `#hc-overlay { position: fixed; inset: 0; pointer-events: none; z-index: 2147483647; }` add

```css
/* The boxes are made once and moved by transform from the overlay's corner (preview.js, `put`). A site's own
   `* { transition: … }` must not make them trail behind what they outline. They are drawn in this order
   whatever order they were made in: rings, their dots, the hover box, the template's other boxes, the
   selection, its handles and size, the guides, what was picked. */
#hc-overlay > * { left: 0; top: 0; transition: none; animation: none; }
#hc-overlay > [hidden] { display: none !important; }
#hc-overlay :is(.hc-dot, .hc-pin) { z-index: 1; }
#hc-overlay .hc-hover { z-index: 2; }
#hc-overlay .hc-same { z-index: 3; }
#hc-overlay .hc-sel { z-index: 4; }
#hc-overlay .hc-handle { z-index: 5; }
#hc-overlay .hc-size { z-index: 6; }
#hc-overlay .hc-guide { z-index: 7; }
#hc-overlay .hc-picked { z-index: 8; }
```

    Then make three edits further down the same file:
    - in the `.hc-box` rule, `transition: opacity .12s ease, box-shadow .12s ease; }` becomes
      `transition: opacity .14s ease, box-shadow .14s ease; } /* .14s is the admin's --fast: its hover pace */`;
    - in the `.hc-size` rule, `transform: translateX(-50%);` becomes `translate: -50% 0;` (the `transform` now
      carries the position; `translate` is applied on top of it and centres the label);
    - the line `#hc-overlay .hc-guide { position: absolute; background: #ff2d78; }` gets two lines after it:
      `#hc-overlay .hc-guide.v { width: 1px; height: 100%; }` and
      `#hc-overlay .hc-guide.h { width: 100%; height: 1px; }`.

## Boundaries

- Do NOT touch `src/web/admin.js` or `admin.css` (plan 006 owns the admin side of resizing; `hc:rect` keeps its
  shape `{x, y, w, h}`), nor the messages, `select`, `startEdit`/`finishEdit`, `check`, `snapLines`, `placeAt`,
  the arrow-key nudge (it keeps using `setProp`), or the history code.
- Do NOT remove `characterData` from the observer (see Target d). Do NOT add a second animation-frame loop.
- Do NOT change which elements a drag writes to or what `hc:move`/`hc:resize` carry: only when and how often.
- Do NOT add dependencies. Markup of the admin is untouched; the overlay's own nodes are this plan's.
- If a step does not match the code you find, STOP and report instead of improvising.

## Verification

- **Mechanical**, from the repository root:
  - `node --check src/web/preview.js` prints nothing.
  - `grep -n 'overlay.textContent = ""' src/web/preview.js` and `grep -n "const place = " src/web/preview.js`
    both print nothing.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome (draft view, an admin who may build).
  - Click an element: a blue box, 8 handles on its edges and corners (the handles over the line), the size label
    centred under it. Drag it: the box, handles and label stay glued to the element with no trailing, pink guides
    appear when an edge lines up with another element and are gone on release. Hold Alt: no snapping.
  - Drag the top-left handle: the bottom-right corner stays where it was; the size label counts in step.
  - Scroll with the element selected, slowly and with a flick: the box never lags behind or jumps.
  - Double-click a text and type until it wraps to another line: the blue box grows with the text at each key;
    handles and size are hidden while typing and return on Enter.
  - Press the chat's pick button and move over the page: one hover box follows the pointer; Shift-click three
    things: three picked boxes; Escape: all gone.
  - Called off: DevTools → device toolbar (touch), press an element and drag down so the browser scrolls instead.
    The element is back where it was, and in the Elements panel its `style` attribute is exactly what it was
    before the gesture (no `translate`, `width`, `height`, `max-width` or `box-sizing` left behind).
  - Node count: DevTools console, choose the preview frame in the context menu, run
    `document.getElementById("hc-overlay").childElementCount` before, during (`setInterval` logging it) and after
    a drag and a scroll: the number does not change (13 with one element selected on a page with no change marks
    and no loop: hover, selection, 8 handles, size, 2 guides).
  - Performance panel: record 3 seconds of dragging an element, then 3 seconds of scrolling with it selected.
    In each animation frame of the preview's thread: the drag shows at most one "Layout" (forced by the one
    measuring pass, after the element's own style was written) and the scroll shows none inside `draw`; no
    "Forced reflow" repeated inside `draw`; no burst of node creation (the "Nodes" line of the memory lane is
    flat); `check` does not appear after a scroll that changed nothing else.
  - Ring fade (only if the page has change marks: `document.querySelectorAll("[data-hc-change]").length > 0` in
    the preview frame, and they are coloured: run `document.documentElement.style.setProperty("--mark", "#f5b700")`
    there): move the pointer on and off a marked element with the Animations panel at 10%. The ring brightens
    and thickens over 140ms and fades back; it never pops.
  - Rendering → "Emulate CSS prefers-reduced-motion: reduce": everything above is the same (nothing here moves by
    itself; the ring's fade is a colour change and stays).
- **Done when**: the overlay's node count is stable through a drag and a scroll, a frame holds one measuring
  pass, a called-off gesture leaves the element's inline style as it was, and every feel check above holds.
