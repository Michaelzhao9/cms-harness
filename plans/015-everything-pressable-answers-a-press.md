# 015 — Everything pressable answers a press

- **Status**: DONE (executed 2026-12-01: 5fb1a23)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: LOW
- **Category**: Physicality + Purpose
- **Estimated scope**: 1 file (`src/web/admin.css`), about 15 changed lines

## Problem

Most buttons give a little under the hand (`scale(.97)`), but some small ones give nothing, the rows that are
pressed all day show nothing between hover and the page changing, and two hovers are out of step with the rest.

```css
/* src/web/admin.css:1033 — current: the controls that fade and give; the second and fourth rules are the lists */
:is(.btn, .btn2, .ib, .txt, .tagpick, .radio, .tabs a, .menu .pop a, .set > summary, .swatch, .seg button) {
  transition: background-color var(--fast) ease, color var(--fast) ease, border-color var(--fast) ease, box-shadow var(--fast) ease, transform var(--fast) var(--ease); }
/* The glass buttons and the tools of the element bar give under the hand like every other button. */
:is(.pen-btn, .pt, .mini-btn, .cb:not(.size), .hand-undo, .cpop button) { transition: background-color var(--fast) ease, transform var(--fast) var(--ease); }
…
:is(.btn, .btn2, .ib, .tagpick, .swatch, .pen-btn, .pt, .mini-btn, .cb:not(.size), .hand-undo, .cpop button):active { transform: scale(.97); }
…
.nav :is(.item, .sub):not([aria-current='page']):hover { background: rgba(0, 0, 0, .04); }
```

1. Pressable, with no press feedback (none of these has a `transition` or an `:active` rule today, except
   `.reply .copy`, whose transition has no `transform`):

```css
/* src/web/admin.css:366 and :370 — the change navigator's stepping buttons and its "take it" pill */
.navigator button { width: 30px; height: 30px; display: flex; align-items: center; justify-content: center; border-radius: 999px; color: #fff; }
.navigator .take { width: auto; height: 30px; display: flex; align-items: center; padding: 0 12px; margin-left: 4px; border-radius: 999px; background: rgba(255, 255, 255, .14); color: #fff; font-weight: 500; }
/* :209 — the × on a picked element's chip;  :218 — the × on a waiting file */
.chip button { width: 20px; height: 20px; display: flex; align-items: center; justify-content: center; border-radius: 10px; }
.fcard .x { position: absolute; top: 3px; right: 3px; width: 24px; height: 24px; display: flex; align-items: center; justify-content: center; border-radius: 14px; font-size: 14px; color: var(--muted); }
/* :1263 — a reply's copy button */
.reply .copy { align-self: flex-start; height: 22px; margin-top: -2px; padding: 0 8px; border-radius: 8px; font-size: 12px; color: var(--muted); opacity: 0; transition: opacity var(--fast) ease, background-color var(--fast) ease, color var(--fast) ease; }
/* :376 — "see it live" on the published pill */
.pubbed a { height: 26px; display: flex; align-items: center; padding: 0 10px; border-radius: 999px; background: rgba(255, 255, 255, .14); }
```

   (The phone's nav button, `.navburger`, needs nothing: it is `<label class="ib navburger">` in
   `src/web/templates/nav.html`, and `.ib` is already in both lists.)

2. Full-width rows with no pressed state: `.nav .item` and `.nav .sub` (hover rule quoted above),
   `.menu .pop a` (`:332`: `.menu .pop a:hover { background: var(--panel); }`), and `.hand-what` (`:928`, a
   transparent button inside `.hand-row`, whose hover is `.hand-row:hover { background: var(--panel); }`). The
   settings rows already have one: `.set > summary:active { background: rgba(0, 0, 0, .045); }`.

3. `.tabs a` and `.seg button` are underline tabs: nothing in the file ever gives them a `transform`, yet they sit
   in the list whose transition includes one.

4. Two hovers out of step:

```css
/* src/web/admin.css:1310 — fades in on a row's hover, though rows answer at once */
.who .attr-edit:not([open]) > summary .txt { opacity: 0; transition: opacity var(--fast) ease; }
/* src/web/admin.css:1362 — a hover that animates `filter` */
.nav .updbtn { background: var(--mark); color: #111; font-weight: 600; box-shadow: 0 1px 2px rgba(0, 0, 0, .14); transition: transform var(--fast) var(--ease), filter var(--fast) ease; }
.nav .updbtn:hover { filter: brightness(1.05); }
```

## Target

- The six small buttons give like every other button: `scale(.97)` under a press, eased with
  `var(--fast) var(--ease)`, by joining the existing lists (no one-off rules).
- Rows darken while pressed and do not scale. They get NO transition from this plan: by a standing decision a row
  answers at once (the sidebar's rows have none today; keep it so).
- Underline tabs keep their colour fades and lose the unused `transform`.
- The "edit" word on a person's row appears at once; the update button's hover is a colour, not a filter.

```css
/* src/web/admin.css — target: the lists (complete rules) */
:is(.btn, .btn2, .ib, .txt, .tagpick, .radio, .menu .pop a, .set > summary, .swatch) {
  transition: background-color var(--fast) ease, color var(--fast) ease, border-color var(--fast) ease, box-shadow var(--fast) ease, transform var(--fast) var(--ease); }
/* Underline tabs and flat options change colour and never give under a press. */
:is(.tabs a, .seg button) { transition: background-color var(--fast) ease, color var(--fast) ease, border-color var(--fast) ease, box-shadow var(--fast) ease; }
/* The glass buttons, the tools of the element bar and the small round buttons give under the hand like every other button. */
:is(.pen-btn, .pt, .mini-btn, .cb:not(.size), .hand-undo, .cpop button, .navigator button, .navigator .take, .chip button, .fcard .x, .pubbed a) { transition: background-color var(--fast) ease, transform var(--fast) var(--ease); }

:is(.btn, .btn2, .ib, .tagpick, .swatch, .pen-btn, .pt, .mini-btn, .cb:not(.size), .hand-undo, .cpop button, .navigator button, .navigator .take, .chip button, .fcard .x, .reply .copy, .pubbed a):active { transform: scale(.97); }

/* target: the rows (the first line exists; the three after it are new, each placed as the steps say) */
.nav :is(.item, .sub):not([aria-current='page']):hover { background: rgba(0, 0, 0, .04); }
/* A row darkens under a press and does not shrink; it answers at once, with no fade. */
.nav :is(.item, .sub):not([aria-current='page']):active { background: rgba(0, 0, 0, .07); }
.menu .pop a:active { background: rgba(0, 0, 0, .08); }
.hand-what:active { background: rgba(0, 0, 0, .045); }

/* target: the copy button (only `, transform var(--fast) var(--ease)` is added) */
.reply .copy { align-self: flex-start; height: 22px; margin-top: -2px; padding: 0 8px; border-radius: 8px; font-size: 12px; color: var(--muted); opacity: 0; transition: opacity var(--fast) ease, background-color var(--fast) ease, color var(--fast) ease, transform var(--fast) var(--ease); }

/* target: the two hovers */
.who .attr-edit:not([open]) > summary .txt { opacity: 0; }
.nav .updbtn { background: var(--mark); color: #111; font-weight: 600; box-shadow: 0 1px 2px rgba(0, 0, 0, .14); transition: transform var(--fast) var(--ease), background-color var(--fast) ease; }
.nav .updbtn:hover { background-color: color-mix(in srgb, var(--mark) 92%, #fff); }
```

Reduced motion: the six names join the list that takes the press scale off (complete rule, as it is at the commit
stamp plus the names; if plan 013 has run it also ends in `!important` and has three more names: keep those):

```css
/* src/web/admin.css — target, inside the existing @media (prefers-reduced-motion: reduce) block */
  :is(.btn, .btn2, .ib, .tagpick, .swatch, input, .pen-btn, .pt, .mini-btn, .cb, .hand-undo, .cpop button, .halt, .send, .navigator button, .navigator .take, .chip button, .fcard .x, .reply .copy, .pubbed a):active { transform: none; }
```

The rows' darker background is a colour with no transition, so it needs nothing there.

## Repo conventions to follow

- Tokens (`src/web/admin.css` `:root`): `--fast: .14s`, `--ease: cubic-bezier(.23, 1, .32, 1)`. A press is
  `transform var(--fast) var(--ease)`; a colour change is `var(--fast) ease`.
- Pressed and hovered grounds are black at a low alpha; exemplar:
  `.set > summary:hover { background: rgba(0, 0, 0, .025); }` / `.set > summary:active { background: rgba(0, 0, 0, .045); }`.
- `color-mix(in srgb, …)` is already how this file derives a shade; exemplar:
  `.btn.danger:hover { background: color-mix(in srgb, var(--bad) 86%, #000); }`.
- Comments are plain present-tense sentences about what the person sees and why.

## Steps

1. In the first list rule (search `:is(.btn, .btn2, .ib, .txt, .tagpick, .radio, .tabs a,`), remove `.tabs a, `
   and `, .seg button` from the selector, and add the `:is(.tabs a, .seg button)` rule with its comment directly
   after it (Target). First confirm with `grep -n "\.tabs a\|\.seg button" src/web/admin.css` that no rule gives
   either a `transform`; if one does, skip this step and report it.
2. In the second list rule (search `:is(.pen-btn, .pt, .mini-btn, .cb:not(.size), .hand-undo, .cpop button) {`),
   append the five names and reword the comment above it as in Target.
3. In the press rule (the one ending `:active { transform: scale(.97); }`), append the six names as in Target.
4. In the rule `.reply .copy {`, append `, transform var(--fast) var(--ease)` to its `transition`.
5. Directly after the line `.nav :is(.item, .sub):not([aria-current='page']):hover { … }` add the comment and the
   `.nav … :active` rule. Directly after `.menu .pop a:hover { background: var(--panel); }` add
   `.menu .pop a:active { background: rgba(0, 0, 0, .08); }`. Directly after the `.hand-what { … }` rule add
   `.hand-what:active { background: rgba(0, 0, 0, .045); }`. Do not add any `transition` for these.
6. In the `@media (prefers-reduced-motion: reduce)` block that contains `.navburger .icon`, in the rule that ends
   `:active { transform: none; }` or `:active { transform: none !important; }`, append
   `, .navigator button, .navigator .take, .chip button, .fcard .x, .reply .copy, .pubbed a` inside the `:is( … )`.
   Change nothing else in that rule.
7. Replace the line quoted at `:1310` with `.who .attr-edit:not([open]) > summary .txt { opacity: 0; }`. Leave
   the two lines after it (`.who li:hover …` and the `@media (hover: none)` one) as they are.
8. Replace the two `.nav .updbtn` lines quoted at `:1362` with the Target ones. Leave
   `.nav .updbtn:active { transform: scale(.96); }` and `.nav .updbtn.failed { … }` as they are (the failed
   button stays white under the pointer because its rule comes later).

## Boundaries

- Do NOT add a `transition` to `.nav .item`, `.nav .sub`, `.hand-what` or `.table` rows, and do NOT remove the
  one `.menu .pop a` and `.set > summary` already have in the first list.
- Do NOT scale rows, tabs or `.txt` links. Do NOT touch `.navburger`, `.halt`, `.send`, the tick boxes (plan 012)
  or the `transition: none` rule of the reduced-motion block (plan 013).
- Do NOT change markup or JS, sizes or resting colours. No new dependencies.
- If a step does not match the code you find, STOP and report instead of improvising.

## Verification

- **Mechanical**, from the repository root:
  - `grep -c "filter: brightness" src/web/admin.css` prints `0`.
  - `grep -c "navigator .take" src/web/admin.css` is 3 higher than before (two lists and the reduced-motion rule).
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome; hold the mouse button down on each (DevTools →
  Animations → 10% to see the easing):
  - Workbench with unpublished changes: the dark pill's ‹ and › buttons and its take-back pill shrink a little
    and come back; the pill itself stays centred.
  - Chat: pick an element (its chip's ×), attach a file (its ×), hover a reply (its copy button): each gives.
  - After a publish, "看线上" on the dark pill gives.
  - Sidebar rows and a row of the hand-edits menu (pencil): the ground darkens at once while held, nothing
    shrinks, nothing fades; the current page's white row does not change. A row of the preview-width menu
    darkens too, with the short fade it already has for its hover (it is in the first list; left as found).
  - A list's tabs and the flat options in Settings: colour still fades on hover, exactly as before.
  - People page: moving over a person's row shows "edit" at once, no fade. Update button (if shown): hover makes
    the yellow slightly lighter, the text stays sharp; a failed (white) one does not change.
  - Phone width (below 860px): the nav's caret button still gives (unchanged).
  - DevTools → Rendering → "Emulate CSS prefers-reduced-motion: reduce": none of the six shrinks; rows still
    darken under a press.
- **Done when**: every control listed gives or darkens as described, no `filter` is animated, and all checks pass.
