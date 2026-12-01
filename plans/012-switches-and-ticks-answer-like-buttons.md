# 012 — Switches and ticks answer like buttons

- **Status**: DONE (executed 2026-12-01: 24c2780)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: MEDIUM
- **Category**: Easing + Physicality + Performance
- **Estimated scope**: 1 file (`src/web/admin.css`), about 10 changed lines

## Problem

1. The yes/no switch of a configuration page sets its own `transition`, which replaces the one every tick box
   gets, so its press (`scale(.92)`, inherited from the tick boxes) snaps with no easing at all. Its knob slides
   with the weak built-in `ease`, though it is a thing on screen moving from one place to another.

```css
/* src/web/admin.css:1004 — current */
.cfg .editor .check input[type='checkbox'] { appearance: none; -webkit-appearance: none; flex: none; position: relative; width: 38px; height: 26px; margin: 0; border: 0; border-radius: 999px; background: var(--rule); cursor: pointer; transition: background .15s ease; }
.cfg .editor .check input[type='checkbox']::after { content: ''; position: absolute; top: 3px; left: 3px; width: 20px; height: 20px; border-radius: 10px; background: #fff; box-shadow: 0 1px 2px rgba(0, 0, 0, .25); transition: transform .15s ease; }
.cfg .editor .check input[type='checkbox']:checked { background: var(--ink); }
.cfg .editor .check input[type='checkbox']:checked::after { transform: translateX(18px); }

/* src/web/admin.css:1015 — current */
@media (prefers-reduced-motion: reduce) { .cfg .editor .check input[type='checkbox'], .cfg .editor .check input[type='checkbox']::after { transition: none; } }
```

2. The tick box and the radio dot press to `scale(.92)` (press feedback belongs between .95 and .98) on the weak
   `ease`, and choosing a radio animates `border-width`, a layout property.

```css
/* src/web/admin.css:1059 — current */
/* A tick and a dot drawn here, so they are the same on every system: empty is a quiet outline, chosen is ink. */
input[type='checkbox'], input[type='radio'] { appearance: none; -webkit-appearance: none; flex: none; width: 18px; height: 18px; margin: 0; border: 1.5px solid var(--ink-3);
  background: #fff center / 12px no-repeat; cursor: pointer; vertical-align: -4px; transition: background-color var(--fast) ease, border-color var(--fast) ease, border-width var(--fast) ease, transform var(--fast) ease; }
input[type='checkbox'] { border-radius: 8px; }
input[type='radio'] { border-radius: 999px; }
:is(input[type='checkbox'], input[type='radio']):hover { border-color: var(--ink); }
:is(input[type='checkbox'], input[type='radio']):active { transform: scale(.92); }
input[type='checkbox']:checked { border-color: var(--ink); background-color: var(--ink);
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 12 12' fill='none' stroke='%23fff' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='M2.5 6.4 5 8.8l4.6-5.4'/%3E%3C/svg%3E"); }
input[type='radio']:checked { border-color: var(--ink); border-width: 5.5px; }
:is(input[type='checkbox'], input[type='radio']):disabled { border-color: var(--rule); background-color: var(--tint); cursor: default; }

/* src/web/admin.css:1116 — current (the first rule of this block switches every input's transitions off) */
@media (prefers-reduced-motion: reduce) {
  :is(.btn, .btn2, .ib, .txt, .tagpick, .radio, .tabs a, .nav .item, .nav .sub, .menu .pop a, .set > summary, .swatch, .seg button, .in, input, .table tbody tr) { transition: none; }
  :is(.btn, .btn2, .ib, .tagpick, .swatch, input, .pen-btn, .pt, .mini-btn, .cb, .hand-undo, .cpop button, .halt, .send):active { transform: none; }
```

## Target

- Tick box and radio (18px): press is `scale(.96)`, eased with `var(--fast) var(--ease)`.
- Switch (38px): no scale under a press (`transform: none`); its answer is the knob. The track's colour fades
  with `var(--fast) ease`; the knob slides with `transform .16s var(--ease-move)`. The distance (`18px`) is not
  changed here. The knob does NOT widen while pressed: a `scaleX` would turn the round knob into an oval and needs
  a different origin in each state, which jumps on release; it is left out on purpose.
- Radio: its dot is drawn the way the tick is drawn, as a white mark (a background image in the shared 12px tile)
  on an ink ground, so choosing one fades `background-color` and `border-color` and nothing changes size. At rest
  it looks as before: an 18px ink disc with a 7px white centre (`r='3.5'`). An SVG circle is used, not a
  `radial-gradient` (a gradient's hard stop is jagged, a soft one blurred) and not an inset `box-shadow` (where
  it meets the border on a round shape a light hairline can show). One line keeps a chosen radio that is switched
  off readable, as its grey ring was.
- Reduced motion: no movement (the knob jumps, nothing scales), colours still fade.

```css
/* src/web/admin.css — target: the switch (only the two `transition` values change, and one rule is added) */
.cfg .editor .check input[type='checkbox'] { appearance: none; -webkit-appearance: none; flex: none; position: relative; width: 38px; height: 26px; margin: 0; border: 0; border-radius: 999px; background: var(--rule); cursor: pointer; transition: background-color var(--fast) ease; }
.cfg .editor .check input[type='checkbox']::after { content: ''; position: absolute; top: 3px; left: 3px; width: 20px; height: 20px; border-radius: 10px; background: #fff; box-shadow: 0 1px 2px rgba(0, 0, 0, .25); transition: transform .16s var(--ease-move); }
.cfg .editor .check input[type='checkbox']:checked { background: var(--ink); }
.cfg .editor .check input[type='checkbox']:checked::after { transform: translateX(18px); }
/* A switch does not give under a press as a tick box does: its knob crossing over is the answer. */
.cfg .editor .check input[type='checkbox']:active { transform: none; }

/* src/web/admin.css — target: its reduced-motion line (the knob jumps across, the track still changes colour) */
@media (prefers-reduced-motion: reduce) { .cfg .editor .check input[type='checkbox']::after { transition: none; } }
```

```css
/* src/web/admin.css — target: tick box and radio (lines not shown here stay exactly as they are) */
input[type='checkbox'], input[type='radio'] { appearance: none; -webkit-appearance: none; flex: none; width: 18px; height: 18px; margin: 0; border: 1.5px solid var(--ink-3);
  background: #fff center / 12px no-repeat; cursor: pointer; vertical-align: -4px; transition: background-color var(--fast) ease, border-color var(--fast) ease, transform var(--fast) var(--ease); }
:is(input[type='checkbox'], input[type='radio']):active { transform: scale(.96); }
/* The dot is drawn like the tick, a white mark on ink: choosing one changes colour and nothing changes size. */
input[type='radio']:checked { border-color: var(--ink); background-color: var(--ink);
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 12 12'%3E%3Ccircle cx='6' cy='6' r='3.5' fill='%23fff'/%3E%3C/svg%3E"); }
:is(input[type='checkbox'], input[type='radio']):disabled { border-color: var(--rule); background-color: var(--tint); cursor: default; }
input[type='radio']:checked:disabled { background-color: var(--rule); }
```

```css
/* src/web/admin.css — target: the first rule of the reduced-motion block loses `input, ` and nothing else, so a
   tick's and a switch's colours still fade there; the second rule already takes the press scale off every input */
  :is(.btn, .btn2, .ib, .txt, .tagpick, .radio, .tabs a, .nav .item, .nav .sub, .menu .pop a, .set > summary, .swatch, .seg button, .in, .table tbody tr) { transition: none; }
```

## Repo conventions to follow

- Tokens (`src/web/admin.css` `:root`): `--fast: .14s` (hover, press, focus), `--ease: cubic-bezier(.23, 1, .32, 1)`
  (answering a press), `--ease-move: cubic-bezier(.77, 0, .175, 1)` (something on screen moving to another
  place). Colour changes use the keyword `ease`. Use the tokens, never the numbers.
- Exemplar of a press in this file:
  `.halt { … transition: background-color var(--fast) ease, transform var(--fast) var(--ease); }` with
  `.halt:active { transform: scale(.96); }`.
- Exemplar of a mark drawn as a background image: the tick, `input[type='checkbox']:checked`, quoted in Problem.
  The new dot uses the same `data:` form and the same escaping (`%3C`, `%3E`, `%23`).
- Comments are plain present-tense sentences about what the person sees and why.

## Steps

1. Switch: in the rule `.cfg .editor .check input[type='checkbox'] {`, change `transition: background .15s ease;`
   to `transition: background-color var(--fast) ease;`. In its `::after` rule change
   `transition: transform .15s ease;` to `transition: transform .16s var(--ease-move);`.
2. Directly after the line `.cfg .editor .check input[type='checkbox']:checked::after { transform: translateX(18px); }`
   add the comment and the `:active { transform: none; }` rule from Target.
3. Replace the reduced-motion line quoted at `:1015` with the Target line (the input itself leaves the selector).
4. Tick box and radio: in the shared rule, change the `transition` value to the Target one (`border-width` goes,
   the `transform` part ends in `var(--ease)`). Change `scale(.92)` to `scale(.96)`.
5. Replace the line `input[type='radio']:checked { border-color: var(--ink); border-width: 5.5px; }` with the
   Target comment and rule, and add `input[type='radio']:checked:disabled { background-color: var(--rule); }`
   directly after the existing `:disabled` line.
6. In the `@media (prefers-reduced-motion: reduce) {` block quoted last in Problem, remove `input, ` from the
   FIRST rule's selector list only. If that rule no longer reads `{ transition: none; }` (plan 013 has already
   rewritten it), change nothing there and say so in your report.

## Boundaries

- Do NOT change sizes, colours, radii, the knob's distance, or the tick's image.
- Do NOT touch the other selectors of the reduced-motion block (plan 013 rewrites it) or `.tagpick`, `.radio`,
  `.check` (the labels).
- Do NOT change markup or JS. No new dependencies.
- If a step does not match the code you find, STOP and report instead of improvising.

## Verification

- **Mechanical**, from the repository root:
  - `grep -c "border-width" src/web/admin.css` prints `0`; `grep -c "scale(.92)" src/web/admin.css` prints `0`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary and open in Chrome: Settings → the admins row (radios "整个环境 / 只管理选中的端"),
  the publish review page (tick boxes beside each change), and a surface's configuration page that has a yes/no
  setting (the switch). BEFORE making any edit, build and run the binary as it is and take a screenshot of a
  chosen radio at page zoom 500%, to compare with afterwards.
  - A chosen radio at rest, zoomed in (DevTools device pixel ratio 2, page zoom 500%): an ink disc 18px across
    with a white centre 7px across, centred, no light ring inside the edge. Same as the earlier screenshot.
  - Choosing another radio: the ring's colour fades in; nothing grows or shifts, the label beside it does not move.
  - Holding the mouse down on a tick box or a radio: it shrinks slightly (to .96) and eases, it does not snap.
  - Holding the mouse down on the switch: it does not shrink. Releasing: the knob crosses, easing in and out
    (Animations panel → 10%: slow start, slow end), while the track changes colour.
  - DevTools → Rendering → "Emulate CSS prefers-reduced-motion: reduce": nothing scales under a press and the
    knob jumps across, while the track's and the tick box's colours still fade.
- **Done when**: no `border-width` or `scale(.92)` is left in the file, the chosen radio at rest matches the
  earlier screenshot, and all checks above pass.
