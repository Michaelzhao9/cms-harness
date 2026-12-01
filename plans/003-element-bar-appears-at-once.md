# 003 — The element bar is there at once, and its menus close like menus

- **Status**: DONE (executed 2026-12-01: cf4fd4d)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: HIGH
- **Category**: Purpose & frequency, Physicality & origin
- **Estimated scope**: 1 file (`src/web/admin.css`), about 8 changed lines

## Problem

1. Selecting an element in the preview shows the element bar (`.cbar`) over it, and the bar plays an entrance every
   time. `closeBar()` hides it on deselect, on Escape and after every preview reload; the next selection shows it
   again (`cbar.hidden = false`, `src/web/admin.js:1437`), so the entrance replays all day. Selecting is done 100+
   times a day: the rule for that frequency is no animation, ever. The entrance is also wrong half the time:
   `placeBar()` puts the bar under the element when there is no room above (`src/web/admin.js:1363`,
   `if (top < 8) top = fr.top - st.top + r.y + r.h + 40;`), and it still rises from `left bottom`.

```css
/* src/web/admin.css:890-891 — current */
.cbar:not([hidden]) { animation: hc-rise .16s var(--ease); transform-origin: left bottom; }
.cpop { animation: hc-drop .16s var(--ease); transform-origin: left top; }
```

```css
/* src/web/admin.css:895-898 — current */
@media (prefers-reduced-motion: reduce) {
  ::view-transition-group(*), ::view-transition-old(*), ::view-transition-new(*) { animation: none !important; }
  .pen-tools, .cbar, .cpop { animation: none !important; }
}
```

2. The small menus inside the bar are `<details class="cmenu" data-menu>` holding an absolutely placed `.cpop`
   (`src/web/templates/home.html:91, 101, 122`). They are caught by the rule that folds things open in place:

```css
/* src/web/admin.css:1102-1109 — current (inside @media (prefers-reduced-motion: no-preference)) */
    .shell details:not(.menu)::details-content { display: flow-root; block-size: 0; overflow: clip; overflow-clip-margin: 2px; transition: block-size .2s var(--ease), content-visibility .2s allow-discrete; }
    .shell details:not(.menu)[open]::details-content { block-size: auto; }
  }
  .menu[open] > .pop { animation: pop-in .16s var(--ease); }
  @supports selector(::details-content) {
    .menu::details-content { opacity: 0; pointer-events: none; transition: opacity .1s ease, content-visibility .1s allow-discrete; }
    .menu[open]::details-content { opacity: 1; pointer-events: auto; transition-duration: 0s; }
  }
```

   A `.cmenu` is not a fold: its popup is out of flow, so the content box is 0 high open or shut and there is no
   height to animate. What is left of the rule is `content-visibility .2s allow-discrete`: on close the popup
   should stay on screen unchanged for 200ms and then vanish. And `.cpop`'s entrance is not tied to `[open]`, so
   it may play only the first time or at the wrong moment. Both are suspicions from reading the code: step 1
   checks them in a browser.

   Every other `<details>` under `.shell` was checked (`grep -rn "<details" src/web/templates`): `.menu` (already
   excluded), and `.set`, `.byname`, `.attr-edit`, `.rt-adv`, `.translation`, `.steps`, `.group`,
   `details[data-end]`, whose content is all in flow: real folds, correct as they are. Only `.cmenu` is wrong.

## Target

The bar has no entrance at all. A bar menu drops in from its button on every open and fades out in place on close,
exactly as the toolbar menus (`.menu`) do.

```css
/* target, replacing src/web/admin.css:890-891 (the .cbar line is deleted) */
.cmenu[open] > .cpop { animation: hc-drop .16s var(--ease); transform-origin: left top; }
```

```css
/* target, the reduced-motion list */
  .pen-tools, .cpop { animation: none !important; }
```

```css
/* target, the fold rule and the menus' exit */
    .shell details:not(.menu, .cmenu)::details-content { display: flow-root; block-size: 0; overflow: clip; overflow-clip-margin: 2px; transition: block-size .2s var(--ease), content-visibility .2s allow-discrete; }
    .shell details:not(.menu, .cmenu)[open]::details-content { block-size: auto; }
  }
  /* A menu of the element bar is not a fold: it hangs out of the flow. It leaves as any menu does, fading where
     it hangs. (Rules of its own, beside the toolbar menus' rule and not merged into it.) */
  @supports selector(::details-content) {
    .cmenu::details-content { opacity: 0; pointer-events: none; transition: opacity .1s var(--ease), content-visibility .1s allow-discrete; }
    .cmenu[open]::details-content { opacity: 1; pointer-events: auto; transition-duration: 0s; }
  }
```

(The toolbar menus' own rules, `.menu[open] > .pop …` and the `.menu::details-content` pair that follow in the
file, are NOT edited by this plan: plan 011 rewrites them, and the two plans must be executable in either order.)

Reduced motion: the exit rules live inside the existing `@media (prefers-reduced-motion: no-preference)` block and
the entrance is switched off by the existing `reduce` list, so with less motion asked for a bar menu opens and
closes at once, like the toolbar menus do today. Nothing moves; the bar itself never animated in that mode.

## Repo conventions to follow

- Tokens are in `src/web/admin.css` `:root`: `--ease: cubic-bezier(.23, 1, .32, 1)` for anything entering or
  leaving. Use it; add no new curve or duration.
- Exemplar to imitate: `src/web/admin.css:1105`, `.menu[open] > .pop { animation: pop-in .16s var(--ease); }` — a
  menu's entrance is keyed on `[open]`, which is why it plays on every open. `.cmenu` gets the same shape.
- `@keyframes hc-rise` stays: `.newpage` (`admin.css:943`) and `.menu.upd[open] > .pop` (`admin.css:1372`) use it.
- Comments are plain English sentences in the present tense that say what the thing does for the person; no
  commented-out code. These edits need no new comment.

## Steps

1. **Browser check first (before any edit).** Build and run the binary, open `/admin` (the draft view, signed in as
   an admin who may build; if clicking an element in the preview shows no bar, STOP). DevTools → Animations panel →
   10%. Click an element in the preview, then in the bar open the first menu (风格 / Style), close it by clicking
   its button again, and open it a second time. Write down:
   - (a) on close, does the popup stay fully visible for about 2 seconds (200ms at 10%) and then vanish in one cut?
   - (b) does the 4px drop-and-fade play on the first open, and again on the second?
   Whatever the answers, go on with steps 2-4 (they are right in every outcome); put the answers in your report.
2. `src/web/admin.css`: delete the whole line
   `.cbar:not([hidden]) { animation: hc-rise .16s var(--ease); transform-origin: left bottom; }`, and replace the
   line `.cpop { animation: hc-drop .16s var(--ease); transform-origin: left top; }` with
   `.cmenu[open] > .cpop { animation: hc-drop .16s var(--ease); transform-origin: left top; }`.
3. Same file, in the `@media (prefers-reduced-motion: reduce)` block quoted above: change
   `.pen-tools, .cbar, .cpop { animation: none !important; }` to `.pen-tools, .cpop { animation: none !important; }`.
4. Same file, in the folding block: in both selectors of the fold rule change `details:not(.menu)` to
   `details:not(.menu, .cmenu)` (declarations unchanged). Then, directly after the closing `}` of the
   `@supports (interpolate-size: allow-keywords) { … }` block that holds the fold rule, and still inside the
   `@media (prefers-reduced-motion: no-preference)` block, insert the comment and the `@supports selector(::details-content)`
   block with the two `.cmenu` rules from Target. Do not edit the `.menu` rules that follow, whatever they look
   like by now (plan 011 may have rewritten them).
5. Rebuild and repeat the check of step 1. If the drop does not play on the second open, or the popup still lingers
   on close, STOP and report what you saw; do not try other selectors.

## Boundaries

- Do NOT touch `src/web/admin.js`, the templates, `.pen-tools`, `.newpage`, `.menu` behaviour, or any other
  `<details>` (they are folds and are right).
- Do NOT change markup or behaviour: motion properties only. A bar menu left open when the bar hides stays as it is.
- Do NOT add dependencies.
- If a quoted line is not found as written, STOP and report instead of improvising.

## Verification

- **Mechanical**, from the repository root:
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
  - `grep -n "cbar" src/web/admin.css | grep -c animation` prints `0`.
- **Feel check**: run the built binary, open `/admin` in Chrome, DevTools → Animations panel at 10%.
  - Click an element: the bar is simply there, fully opaque in its first frame; the Animations panel lists nothing
    for `.cbar`. Click five different elements quickly: never a fade or a rise.
  - Click an element at the very top of the preview (the bar goes under it): also no motion.
  - Open 风格: the popup drops 4px from the button's left top while fading in, on the first open and on every
    later one. Open the "…" menu: the same.
  - Close a bar menu by its button, by clicking elsewhere in the admin, and with Escape: it fades out in place in
    about 1 second at 10% (100ms), without moving, and never sits unchanged before vanishing.
  - A settings row and a sidebar folder still fold open and shut by height (the fold rule still reaches them).
  - Rendering → "Emulate CSS prefers-reduced-motion: reduce": the bar and its menus appear and go at once; button
    hover and pressed colours still change.
- **Done when**: `.cbar` has no animation in any mode, the bar's menus enter on every open and fade on close, and
  the folds elsewhere behave as before.
