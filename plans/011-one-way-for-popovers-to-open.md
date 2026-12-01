# 011 — One way for popovers to open

- **Status**: DONE (executed 2026-12-01: 941516e)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: MEDIUM
- **Category**: Cohesion + Physicality + Interruptibility
- **Estimated scope**: 1 file (`src/web/admin.css`), about 20 changed lines

## Problem

Things that pop out of a button open in two dialects. The menus (`<details class="menu">` with a `.pop` inside)
unroll from the top across their full width with a `clip-path`, although every one of them hangs by its right
edge under its button. Everything else (the element bar's menus, the pen's tools, the update card) fades in while
growing from `scale(.97)` out of a corner. The pen's tools take .18s where the others take .16s. And because the
menu's entrance is a keyframe animation, opening a menu again during its 100ms fade-out starts the unroll over
from fully clipped.

```css
/* src/web/admin.css:1105 — current (inside @media (prefers-reduced-motion: no-preference) { … }) */
  .menu[open] > .pop { animation: pop-in .16s var(--ease); }
  @supports selector(::details-content) {
    .menu::details-content { opacity: 0; pointer-events: none; transition: opacity .1s ease, content-visibility .1s allow-discrete; }
    .menu[open]::details-content { opacity: 1; pointer-events: auto; transition-duration: 0s; }
  }

/* src/web/admin.css:1114 — current (after that block) */
/* The room around the menu is for its shadow, which the clip would otherwise cut. */
@keyframes pop-in { from { clip-path: inset(-40px -40px 100% -40px); } to { clip-path: inset(-40px); } }

/* src/web/admin.css:889 and :894 — current */
.pen-tools:not([hidden]) { animation: hc-from-right .18s var(--ease); transform-origin: right center; }
@keyframes hc-from-right { from { opacity: 0; transform: translateX(8px) scale(.97); } }

/* src/web/admin.css:1371 — current (the update card, which opens upward) */
.menu.upd[open] > .pop { animation: none; }
@media (prefers-reduced-motion: no-preference) { .menu.upd[open] > .pop { animation: hc-rise .16s var(--ease); transform-origin: right bottom; } }
```

Where each `.pop` sits (read from the file; none of this changes):

| Rule | Position | Corner nearest its button |
| --- | --- | --- |
| `.menu .pop` (`:329`, the width menu) | `top: 40px; right: 0` | `right top` |
| `.who .menu .pop` (`:536`, a person's forms) | `top: 30px`, `right: 0` inherited | `right top` |
| `.menu .hand-pop` (`:921`), `.menu .navl-pop` (`:962`), `.menu .form-pop` (`:975`), `.menu .sheet-pop` (`:1126`) | size only, position inherited | `right top` |
| `.nav .updpop` (`:1367`, the update card) | `top: auto; bottom: calc(100% + 10px); right: -8px` | `right bottom` |

## Target

One family: a popover that belongs to a button fades from 0 to 1 while it grows from `scale(.97)` and travels 4px
away from that button, in 160ms on `var(--ease)`, with `transform-origin` on the corner nearest the button.

For the menus this is done with transitions, not keyframes, so that it can be turned round. How, and why this
shape (it was tried in Chromium 156 on a scratch page before this plan was written):

- A closed `<details>` hides its content with `content-visibility: hidden` on `::details-content`. The `.pop`
  inside is skipped while closed and keeps the style it had when it was last drawn, so `@starting-style` on the
  `.pop` fires on the FIRST opening only, never on the second. It is therefore not enough alone.
- `::details-content` itself is always styled, so the fade lives there, as a transition in both directions: 160ms
  in, 100ms out. Reopened mid-fade, the opacity carries on from where it is.
- The growing lives on the `.pop` as a transition between a closed-state rule and the open state. On closing, the
  `.pop` goes back to its small size with no duration after a delay of .08s, when the .1s fade has left nothing to
  see (the exit therefore stays a plain fade); reopened before that, it has not moved, so nothing restarts.
  `@starting-style` covers the very first opening.
- A `transform` must NOT be put on `::details-content`: it would become the containing block of the absolutely
  positioned `.pop` and move it.

```css
/* src/web/admin.css — target: replaces the five lines quoted first in Problem, same place, inside the
   @media (prefers-reduced-motion: no-preference) block */
  /* A menu comes out of its button: it fades in while it grows a little from the corner nearest the button, and
     fades out where it stands. Both are transitions, so a menu opened again while it is still closing carries on
     from where it is instead of starting over. The fade is on the content box of the <details>, which is always
     there to ease; the growing is on the menu itself, which goes back to its small size only once nothing of it
     can be seen (.08s into the .1s fade), ready for the next opening. A browser without ::details-content opens
     and closes them at once. */
  @supports selector(::details-content) {
    .menu::details-content { opacity: 0; pointer-events: none; transition: opacity .1s var(--ease), content-visibility .1s allow-discrete; }
    .menu[open]::details-content { opacity: 1; pointer-events: auto; transition-duration: .16s; }
    .menu > .pop { transform-origin: right top; transition: transform .16s var(--ease); }
    .menu:not([open]) > .pop { transform: translateY(-4px) scale(.97); transition: transform 0s .08s; }
    @starting-style { .menu[open] > .pop { transform: translateY(-4px) scale(.97); } }
    /* The update card opens upward from its button at the foot of the sidebar. */
    .menu.upd > .pop { transform-origin: right bottom; }
    .menu.upd:not([open]) > .pop { transform: translateY(4px) scale(.97); }
    @starting-style { .menu.upd[open] > .pop { transform: translateY(4px) scale(.97); } }
  }
```

```css
/* src/web/admin.css — target: the pen's tools (they stand left of the pen and come out of it) */
.pen-tools:not([hidden]) { animation: hc-from-right .16s var(--ease); transform-origin: right center; }
@keyframes hc-from-right { from { opacity: 0; transform: translateX(4px) scale(.97); } }
```

The pen's tools keep a keyframe: they are shown by taking `hidden` off (from `display: none`), they have no exit,
and hidden they are gone at once, so there is nothing half-way to turn round from.

Deleted outright: `@keyframes pop-in` with the comment line above it, and the two update-card lines at `:1371`
(the transition family above replaces them). `@keyframes hc-rise` STAYS: `.cbar` and `.newpage` use it.

Reduced motion: all of the menu rules above sit inside the existing `no-preference` block, so with reduced motion
a menu opens and closes at once, exactly as it does today (plan 013 then gives it a fade without movement). The
pen's tools are already switched off there by `.pen-tools, .cbar, .cpop { animation: none !important; }`; keep it.

## Repo conventions to follow

- Tokens (`src/web/admin.css` `:root`): `--ease: cubic-bezier(.23, 1, .32, 1)` for anything entering or leaving.
  Use the token, never the numbers.
- Motion that moves something sits inside `@media (prefers-reduced-motion: no-preference) { … }`; exemplar: the
  block these rules are in (it starts above `@supports (interpolate-size: allow-keywords)`).
- Entrances of this family already in the file, to match in size and pace:
  `.cpop { animation: hc-drop .16s var(--ease); transform-origin: left top; }` with
  `@keyframes hc-drop { from { opacity: 0; transform: translateY(-4px) scale(.97); } }`.
- Comments are plain present-tense sentences about what the person sees and why (see the one in Target).

## Steps

1. In `src/web/admin.css`, find the five lines quoted first in Problem (search `pop-in .16s`). Replace them with
   the Target block. Lines that other plans may have added next to them (rules starting `.keys` or
   `.menu:has(> summary:focus-visible)`, from plan 002) stay untouched, after the new block.
2. Delete the comment line `/* The room around the menu is for its shadow, which the clip would otherwise cut. */`
   and the `@keyframes pop-in …` line under it. Then `grep -n "pop-in" src/web/admin.css` must print nothing.
3. Delete the two lines quoted last in Problem (`.menu.upd[open] > .pop { animation: none; }` and the `@media`
   line with `hc-rise` directly under it).
4. Replace the `.pen-tools:not([hidden])` line and the `@keyframes hc-from-right` line with the Target versions
   (`.18s` becomes `.16s`, `translateX(8px)` becomes `translateX(4px)`).
5. In the comment that opens the section (`/* ---- folding ----`, a few lines above), replace the words
   `a menu unrolls downward from its button.` with `a menu is not a fold: it comes out of its button (below).`
6. Confirm the table in Problem still holds: for each selector listed, read its rule and check it sets no
   `left`, and no `top`/`bottom` other than those listed. If one differs, STOP and report it.

## Boundaries

- Do NOT touch `.cbar`, `.cmenu`, `.cpop` or their keyframes `hc-rise`/`hc-drop` (plan 003 owns the element bar),
  nor `.newpage` (a centred panel: it keeps `hc-rise` and its centre origin).
- Do NOT put `transform`, `translate` or `scale` on `::details-content`.
- Do NOT change the fold rules (`.shell details:not(.menu)::details-content`, plans 003 and 016) or the floating
  conversation's rules in the same block.
- Do NOT change markup, `admin.js`, or any `.pop`'s position or size. No new dependencies.
- If a step does not match the code you find, STOP and report instead of improvising.

## Verification

- **Mechanical**, from the repository root:
  - `grep -c "pop-in" src/web/admin.css` prints `0`; `grep -c "hc-rise" src/web/admin.css` prints `3` (the
    `.cbar` rule, the keyframe, `.newpage`), or fewer only if plan 003 has already removed the `.cbar` one.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome, DevTools → Animations panel → 10% playback. Use
  the mouse (plan 002 makes keyboard opening instant on purpose).
  - Workbench toolbar, the preview-width menu (screen icon with a small caret): it fades in and grows from its
    TOP RIGHT corner, moving down about 4px; no edge wipes across it and its shadow is never cut.
  - Open it, close it, open it again several times: every opening after the first animates like the first (if
    only the first one grows, the closed-state rule is missing).
  - At 10% speed, click the button to close and click again while the menu is still fading: the fade turns round
    from where it is; the menu does not blink out and start again from small.
  - Closing: the menu fades where it stands and does not shrink or slide while visible.
  - The same on a People page ("换密码" on a person's row), on a collection ("导入导出") and the hand-edits menu
    (pencil) on the workbench: each is in the right place, by its button, and grows from its top right corner.
  - If a yellow "更新" button shows at the foot of the sidebar: its card grows from its BOTTOM right corner and
    travels up.
  - The pen (bottom right of the workbench): its tools come out of the pen, 4px, at the same pace as the menus.
  - Click inside an open menu's form field and on its buttons: everything is clickable (nothing covers it).
  - DevTools → Rendering → "Emulate CSS prefers-reduced-motion: reduce": menus and the pen's tools open and
    close at once with no movement (their fade comes with plan 013).
- **Done when**: `pop-in` is gone, every `.menu` popover opens with the fade-and-grow from its own corner on
  every opening, a reopen mid-close does not restart, and all checks above pass.
