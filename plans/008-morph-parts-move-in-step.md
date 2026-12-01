# 008 — The parts of a morph swap in step

- **Status**: DONE (executed 2026-12-01: b0f7a51, 76261d2; a second commit corrects a comment the plan had missed)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: MEDIUM
- **Category**: Cohesion & tokens (with Easing & duration)
- **Estimated scope**: 1 file (`src/web/admin.css`), about 14 changed lines in one block

## Problem

Two things morph through the browser's view transitions: the sidebar folding narrow or opening (the root element
carries the class `vt-nav` while it runs) and the chat changing size between a column, a bar and a round button
(`vt-chat`). Each morph moves several boxes at once: the sidebar, the chat, the work area (`main`) and the site
preview inside it (`stage`). The boxes do share one duration and one curve. The PICTURES inside the boxes do not:
each fades on its own window with the browser keyword `ease`, so the parts of one motion finish at four different
moments, and the chat goes dim half-way.

With `--vt` = 240ms, today:

| Part | Old picture | New picture | Fault |
| --- | --- | --- | --- |
| chat (while `vt-chat`) | fades out 0–108ms | fades in 60–204ms | both nearly transparent around 100ms: the chat dims mid-morph |
| sidebar (while `vt-nav`) | fades out 0–144ms | fades in 0–144ms | fine by itself |
| work area | stays, then fades out 144–240ms | there from the start, under it | swaps last, 96ms after everything else has |
| preview | stays under | fades in 0–120ms | has swapped while the bar around it still shows the old page |

```css
/* src/web/admin.css:861 — current (the block's comment and its first rules) */
/* ---- motion: the chat's sizes and the sidebar's fold morph instead of jumping ----
   One motion, one pace (--vt) and one curve for everything that moves with it: the sidebar's edge, the chat and
   the work area travel together. Going from page to page is not one of them: that is immediate. admin.js runs
   these and marks the page while one does (`vt-nav`: the sidebar folds; `vt-chat`: the chat changes size). */
:root { --vt: .24s; }
```

```css
/* src/web/admin.css:871 — current */
::view-transition-group(*) { animation-duration: var(--vt); animation-timing-function: var(--ease-drawer); }
```

```css
/* src/web/admin.css:880 — current */
.vt-chat::view-transition-old(chat), .vt-chat::view-transition-new(chat) { display: block; object-position: center bottom; mix-blend-mode: normal; }
.vt-chat::view-transition-old(chat) { animation: hc-vt-out calc(var(--vt) * .45) ease both; }
.vt-chat::view-transition-new(chat) { animation: hc-vt-in calc(var(--vt) * .6) ease calc(var(--vt) * .25) both; }
```

```css
/* src/web/admin.css:885 — current */
.vt-nav::view-transition-old(nav) { display: block; width: 100%; height: 100%; object-fit: none; object-position: left top; animation: hc-vt-out calc(var(--vt) * .6) ease both; }
.vt-nav::view-transition-new(nav) { animation: hc-vt-in calc(var(--vt) * .6) ease both; }
```

```css
/* src/web/admin.css:899 — current */
/* The work area is pushed, not stretched: the page as it was keeps its left edge on what moves it and travels
   whole, then gives way to the page as it is, which has waited under it. */
::view-transition-group(main) { overflow: clip; border-radius: 14px; }
::view-transition-old(main), ::view-transition-new(main) { width: 100%; height: 100%; object-fit: none; object-position: left top; mix-blend-mode: normal; }
::view-transition-old(main) { z-index: 1; animation: hc-vt-out calc(var(--vt) * .4) ease calc(var(--vt) * .6) both; }
::view-transition-new(main) { animation: none; }
```

```css
/* src/web/admin.css:909 — current */
::view-transition-old(stage), ::view-transition-new(stage) { height: auto; mix-blend-mode: normal; }
::view-transition-old(stage) { animation: none; }
::view-transition-new(stage) { animation: hc-vt-in calc(var(--vt) * .5) ease both; }
```

A second, smaller fault: every box travels on `--ease-drawer`. That curve is right for the sidebar, which is a
drawer. The chat changing size is a thing already on screen taking another shape, for which the rule is an
ease-in-out curve; the repo has that curve as a token, `--ease-move: cubic-bezier(.77, 0, .175, 1)`, and uses it
nowhere.

## Target

One window for every swap: the first 60% of the motion (`--vt-swap`), from the first frame, on the repo's
ease-out curve `--ease` (`cubic-bezier(.23, 1, .32, 1)`), with no delays. The boxes then travel the remaining 40%
carrying only what is new, and settle together.

- chat: old out and new in over the same window with the same curve, blended `plus-lighter` (the browser's own
  blend for a crossfade: where the two pictures overlap, their opacities add up to 1, so there is no dim moment).
- sidebar: unchanged window, curve becomes `--ease`.
- work area: the old page is on top and fades out over the window (the new page is whole underneath, so nothing
  dims); it no longer waits.
- preview: the new picture fades in over the same window.

The sidebar's fold keeps `--ease-drawer` at 240ms. The chat's size change travels on `--ease-move` at 280ms (an
ease-in-out curve starts gently, so it is given 40ms more; still under the 300ms ceiling for interface motion).

```css
/* src/web/admin.css — target: the block's comment and tokens */
/* ---- motion: the chat's sizes and the sidebar's fold morph instead of jumping ----
   One motion: the boxes (the sidebar's edge, the chat, the work area, the preview in it) travel together, at one
   pace (--vt) and on one curve, and what is inside them changes over in the first part of the way (--vt-swap), so
   that everything arrives already as it will be. The sidebar is a drawer and moves like one; the chat changing
   size is a thing on screen taking another shape, which starts and ends gently and is given a little longer.
   Going from page to page is not one of these: that is immediate. admin.js runs them and marks the page while one
   does (`vt-nav`: the sidebar folds; `vt-chat`: the chat changes size). */
:root { --vt: .24s; --vt-swap: calc(var(--vt) * .6); }
:root.vt-chat { --vt: .28s; }
```

```css
/* target */
::view-transition-group(*) { animation-duration: var(--vt); animation-timing-function: var(--ease-drawer); }
.vt-chat::view-transition-group(*) { animation-timing-function: var(--ease-move); }
```

```css
/* target */
.vt-chat::view-transition-old(chat), .vt-chat::view-transition-new(chat) { display: block; object-position: center bottom; mix-blend-mode: plus-lighter; }
.vt-chat::view-transition-old(chat) { animation: hc-vt-out var(--vt-swap) var(--ease) both; }
.vt-chat::view-transition-new(chat) { animation: hc-vt-in var(--vt-swap) var(--ease) both; }
```

```css
/* target */
.vt-nav::view-transition-old(nav) { display: block; width: 100%; height: 100%; object-fit: none; object-position: left top; animation: hc-vt-out var(--vt-swap) var(--ease) both; }
.vt-nav::view-transition-new(nav) { animation: hc-vt-in var(--vt-swap) var(--ease) both; }
```

```css
/* target */
/* The work area is pushed, not stretched: the page as it was keeps its left edge on what moves it and gives way,
   over the first part of the way, to the page as it is, which is whole under it. */
::view-transition-group(main) { overflow: clip; border-radius: 14px; }
::view-transition-old(main), ::view-transition-new(main) { width: 100%; height: 100%; object-fit: none; object-position: left top; mix-blend-mode: normal; }
::view-transition-old(main) { z-index: 1; animation: hc-vt-out var(--vt-swap) var(--ease) both; }
::view-transition-new(main) { animation: none; }
```

```css
/* target */
::view-transition-old(stage), ::view-transition-new(stage) { height: auto; mix-blend-mode: normal; }
::view-transition-old(stage) { animation: none; }
::view-transition-new(stage) { animation: hc-vt-in var(--vt-swap) var(--ease) both; }
```

Everything else in the block stays exactly as it is: the `view-transition-name` lines, the rules that hide the old
chat and sidebar pictures when they only move, the two `@keyframes`, the `:root:has(.stage…)` rule for tablet and
phone previews, and the reduced-motion rule
`::view-transition-group(*), ::view-transition-old(*), ::view-transition-new(*) { animation: none !important; }`.

## Repo conventions to follow

- Tokens are custom properties on `:root` in `src/web/admin.css`; a derived value is a `calc()` of a token
  (exemplar: the durations being replaced). The view-transition pseudo-elements inherit custom properties from the
  root element, which is why `:root.vt-chat { --vt: … }` reaches them.
- A rule for one kind of morph is written `.vt-chat::view-transition-…` / `.vt-nav::view-transition-…` (the class
  is on the root element; exemplars quoted above).
- The block's comment is prose that says what the person sees; when the behaviour changes, the comment is
  rewritten to stay true (Target gives the new text).

## Steps

1. In `src/web/admin.css`, replace the block comment and the `:root { --vt: .24s; }` line with the Target version
   (comment, the `:root` line with `--vt-swap`, and the new `:root.vt-chat` line).
2. Directly after the `::view-transition-group(*) { … }` line, add the `.vt-chat::view-transition-group(*)` line.
3. Replace the three `.vt-chat::view-transition-…(chat)` rules with the Target versions.
4. Replace the two `.vt-nav::view-transition-…(nav)` rules with the Target versions.
5. Replace the comment above `::view-transition-group(main)` and the `::view-transition-old(main)` rule with the
   Target versions (the group rule, the shared old/new rule and the `new(main)` rule are unchanged).
6. Replace the `::view-transition-new(stage)` rule with the Target version.
7. Confirm with `grep -n "hc-vt-" src/web/admin.css` that no `hc-vt-in`/`hc-vt-out` use is left with the keyword
   `ease` or with a `calc(var(--vt) * …)` duration or delay.

## Boundaries

- Only this block of `src/web/admin.css`. Do NOT touch `admin.js`, the popover keyframes that sit in the middle of
  the block (`.pen-tools`, `.cbar`, `.cpop`, `hc-rise`, `hc-drop`, `hc-from-right`: other plans own them), or the
  reduced-motion rules.
- Do NOT change which parts are named (`view-transition-name`), their anchors (`object-position`) or the clipping.
- Do NOT tune the numbers by eye. If the feel check fails, STOP and report what you saw; the values are decided here.
- No markup changes, no new dependencies.

## Verification

- **Mechanical**: from the repository root:
  - `grep -c "var(--vt-swap)" src/web/admin.css` prints `6` (the six uses: chat old and new, sidebar old and new,
    work area old, preview new; the definition `--vt-swap:` does not match this pattern).
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` (the workbench, with the site preview showing) in Chrome. In
  DevTools → Elements → Styles, add `:root { --vt: 2.4s !important; }` so each morph takes 2.4 seconds.
  - Fold the sidebar: by about 60% of the way the sidebar shows only its new content, the work area shows only
    the new page, and the preview only its new size; from there the edges travel on and all stop on the same frame.
    Nothing is half-transparent after the 60% point.
  - Change the chat docked → floating → mini → floating → docked: at no moment is the chat dimmer than its
    surroundings (before the fix it dimmed around 40% of the way). The composer (the input box) stays put at the
    bottom while the box around it changes.
  - Remove the override and do each once at real speed: the fold feels quick from the first frame; the chat's size
    change starts gently and lands gently, without feeling late. If it feels late to you, report it; do not change
    the curve.
  - DevTools → Rendering → emulate `prefers-reduced-motion: reduce`: both changes happen at once, with no morph.
- **Done when**: at 2.4s playback every part has finished swapping at the same point of each morph, the chat never
  dims, and all four parts settle on one frame.
