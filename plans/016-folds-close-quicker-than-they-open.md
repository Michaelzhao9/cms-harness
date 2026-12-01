# 016 — Folds close quicker than they open

- **Status**: DONE (executed 2026-12-01: a07b7f2)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: LOW
- **Category**: Easing
- **Estimated scope**: 1 file (`src/web/admin.css`), 13 changed lines

## Problem

Everything that folds in place (a surface and a folder in the sidebar, a settings row, the steps of a reply, the
nav on a phone) opens and closes at the same .2s, and so do the carets that turn with them. Something that is
being put away should be out of the way sooner than something that is arriving: exits are quicker than
entrances.

```css
/* src/web/admin.css:1102 — current, inside @media (prefers-reduced-motion: no-preference) and
   @supports (interpolate-size: allow-keywords). Plan 003 may have changed `details:not(.menu)` to also leave out
   `.cmenu`: whatever the selector is now, KEEP it and change only what the steps say. */
    .shell details:not(.menu)::details-content { display: flow-root; block-size: 0; overflow: clip; overflow-clip-margin: 2px; transition: block-size .2s var(--ease), content-visibility .2s allow-discrete; }
    .shell details:not(.menu)[open]::details-content { block-size: auto; }

/* src/web/admin.css:78, :94, :146, :590 — current: the carets */
.nav .group > summary > .icon:last-child { flex-shrink: 0; color: var(--muted); transition: transform .2s var(--ease); transform: rotate(-90deg); }
.nav .group[open] > summary > .icon:last-child { transform: none; }
.nav .surface > details > summary > .icon { transition: transform .2s var(--ease); transform: rotate(-90deg); }
.nav .surface > details[open] > summary > .icon { transform: none; }
.steps summary .icon { transition: transform .2s var(--ease); }
.steps[open] summary .icon { transform: rotate(90deg); }
.set > summary > .icon { color: var(--ink-3); transition: transform .2s var(--ease); }
.set[open] > summary > .icon { transform: rotate(180deg); }

/* src/web/admin.css:1161 — current: the phone nav's button, inside @media (max-width: 860px) */
  .navburger .icon { transition: transform .2s var(--ease); }
  .nav:has(.navopen:checked) .navburger .icon { transform: rotate(180deg); }

/* src/web/admin.css:1326 — current: the phone nav itself, inside no-preference, max-width: 860px and @supports */
      .shell .nav { overflow: clip; transition: block-size .2s var(--ease); }
      .shell .nav:not(:has(.navopen:checked)) { block-size: 53px; }
      .nav > :not(.brand) { transition: display .2s allow-discrete; }
```

## Target

Opening stays 200ms; closing is 150ms; the curve stays `var(--ease)`. A fold and its caret always use the same
duration, so they finish together.

How it works: a transition takes its duration from the rule that applies in the state being ENTERED. So each
closed-state rule (the base rule) carries `.15s`, and each open-state rule adds `transition-duration: .2s`.

```css
/* src/web/admin.css — target: the fold (selector as found; shown here as it is at the commit stamp) */
    .shell details:not(.menu)::details-content { display: flow-root; block-size: 0; overflow: clip; overflow-clip-margin: 2px; transition: block-size .15s var(--ease), content-visibility .15s allow-discrete; }
    .shell details:not(.menu)[open]::details-content { block-size: auto; transition-duration: .2s; }

/* target: the carets */
.nav .group > summary > .icon:last-child { flex-shrink: 0; color: var(--muted); transition: transform .15s var(--ease); transform: rotate(-90deg); }
.nav .group[open] > summary > .icon:last-child { transform: none; transition-duration: .2s; }
.nav .surface > details > summary > .icon { transition: transform .15s var(--ease); transform: rotate(-90deg); }
.nav .surface > details[open] > summary > .icon { transform: none; transition-duration: .2s; }
.steps summary .icon { transition: transform .15s var(--ease); }
.steps[open] summary .icon { transform: rotate(90deg); transition-duration: .2s; }
.set > summary > .icon { color: var(--ink-3); transition: transform .15s var(--ease); }
.set[open] > summary > .icon { transform: rotate(180deg); transition-duration: .2s; }

/* target: the phone nav's button */
  .navburger .icon { transition: transform .15s var(--ease); }
  .nav:has(.navopen:checked) .navburger .icon { transform: rotate(180deg); transition-duration: .2s; }

/* target: the phone nav. Here the base rule is the OPEN state and the `:not(:has(…:checked))` rule the closed
   one, so the closed rule gets the shorter time. The rows' `display` transition only matters while closing (it
   keeps them drawn until the nav has closed over them), so it is simply the closing time. */
      .shell .nav { overflow: clip; transition: block-size .2s var(--ease); }
      .shell .nav:not(:has(.navopen:checked)) { block-size: 53px; transition-duration: .15s; }
      .nav > :not(.brand) { transition: display .15s allow-discrete; }
```

Reduced motion needs no change: the folds and the phone nav only exist under `no-preference`, and the carets are
switched off by the existing rules `@media (prefers-reduced-motion: reduce) { .set > summary > .icon { transition: none; } }`
and `.nav summary > .icon, .steps summary .icon, .navburger .icon { transition: none; }`. Those set
`transition-property` to none, which holds whatever the duration is. Leave them as they are.

## Repo conventions to follow

- Curves are tokens in `src/web/admin.css` `:root`; folding uses `--ease: cubic-bezier(.23, 1, .32, 1)`. Keep it.
- The comment that opens the section (`/* ---- folding ----`, just above the fold rules) describes what a fold
  does for the person; add one sentence to it (step 6) in the same plain present tense.
- One declaration added to an existing one-line rule stays on that line, as everywhere in this file.

## Steps

1. The fold: in the rule whose selector ends `::details-content` and whose declarations start
   `display: flow-root; block-size: 0;`, change both `.2s` to `.15s`. In the rule directly under it (the same
   selector with `[open]`, declaration `block-size: auto;`) add `transition-duration: .2s;`. Do not edit either
   selector.
2. The four carets: in each closed-state rule quoted in Problem change `transition: transform .2s var(--ease)` to
   `transition: transform .15s var(--ease)`, and in the `[open]` rule directly under each add
   `transition-duration: .2s;` (Target).
3. The phone nav's button: the same two edits on the two `.navburger .icon` lines.
4. The phone nav: add `transition-duration: .15s;` to the `.shell .nav:not(:has(.navopen:checked))` rule, and
   change `.2s` to `.15s` in `.nav > :not(.brand) { transition: display .2s allow-discrete; }`. The line
   `.shell .nav { overflow: clip; transition: block-size .2s var(--ease); }` stays as it is.
5. `grep -n "\.2s" src/web/admin.css` and check every remaining hit against this list of things that are NOT
   folds and must still read `.2s`: `.login button`, `.lang-switch a`, `.signin-form input`,
   `.signin-form button`, `.note { animation: hc-settle .2s …`, the `.chat-floating .chat.open` line
   (`translate .2s`, plan 020's), `.shell .nav { … block-size .2s …`, and the two `hc-glint 2.2s` lines. Anything else with `.2s` that turns a caret
   or folds something: STOP and report it.
6. In the `/* ---- folding ----` comment, after the sentence that ends `and nothing fades.`, add:
   `It folds shut a little quicker than it folds open, and its caret turns in the same time.`

## Boundaries

- Do NOT change any selector (plan 003 owns `details:not(.menu)`), any curve, any rotation angle, or the `53px`.
- Do NOT touch the menus' rules (`.menu::details-content`, `.menu > .pop`: plan 011) or the reduced-motion rules.
- Do NOT change markup or JS. No new dependencies.
- If a step does not match the code you find, STOP and report instead of improvising.

## Verification

- **Mechanical**, from the repository root:
  - `grep -c "transition-duration: .2s" src/web/admin.css` is 6 higher than before (the fold, four carets, the
    phone button); `grep -c "transition-duration: .15s" src/web/admin.css` is 1 higher (the phone nav).
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome, DevTools → Animations panel. Use the mouse.
  - Settings: open a row, then close it. In the Animations panel the opening's `block-size` and the caret's
    `transform` both last 200ms; the closing's both last 150ms. At 10% playback the caret and the fold stop at
    the same moment in both directions.
  - Settings: with one row open, open another (the first closes by itself): the closing one is done before the
    opening one; the page does not jump at the end.
  - Sidebar: fold a surface and a folder shut and open; a reply's steps in the chat: the same two durations.
  - Close a fold and open it again half-way (10% playback): it turns round from where it is, no jump.
  - Width below 860px (DevTools device toolbar): press the nav's caret button: the nav folds down in 200ms and
    back up in 150ms; while it folds up its rows stay drawn until it has closed over them (no blank flash).
  - DevTools → Rendering → "Emulate CSS prefers-reduced-motion: reduce": folds, carets and the phone nav change
    at once, as before.
- **Done when**: every fold and its caret open in 200ms and close in 150ms together, and all checks pass.
