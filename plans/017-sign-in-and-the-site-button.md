# 017 — Tighten the sign-in press, the sign-in dot and the public site's button

- **Status**: DONE (executed 2026-12-01: 5e1bbba)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in
  `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, not the line number; if the
  quoted code is not found, STOP)
- **Severity**: LOW
- **Category**: Easing + Physicality + Accessibility
- **Estimated scope**: 2 files (`src/web/admin.css`, `src/web/templates/site/layout.html`), about 8 lines

## Problem

**1. The sign-in button answers a press in 200ms, and gives too little.** Press feedback belongs in 100-160ms and a
press scale in 0.95-0.98; every other button in the admin uses `--fast` (.14s) and this one does not:

```css
/* src/web/admin.css:742-745 — current */
.signin-form button { height: 46px; margin-top: 6px; border-radius: 10px; background: var(--ink); color: #fff; font-weight: 500;
  transition: transform .2s var(--ease), background .2s var(--ease); }
.signin-form button:hover { background: #000; }
.signin-form button:active { transform: scale(.985); }
```

It is also missing from the reduced-motion list that drops press scaling:

```css
/* src/web/admin.css:1118 — current */
  :is(.btn, .btn2, .ib, .tagpick, .swatch, input, .pen-btn, .pt, .mini-btn, .cb, .hand-undo, .cpop button, .halt, .send):active { transform: none; }
```

**2. The decorative dot on the sign-in picture is the only bouncy thing in the product**, and it grows from half size:

```css
/* src/web/admin.css:762-763 and :766 — current */
.art-dot { position: absolute; top: -13px; left: -13px; width: 30px; height: 30px; border-radius: 999px; background: var(--mark);
  box-shadow: 0 0 0 5px #fff, 0 6px 14px -4px rgba(16, 16, 24, .3); animation: art-dot .6s cubic-bezier(.3, 1.5, .5, 1) .95s both; }
@keyframes art-dot { from { opacity: 0; transform: scale(.5); } to { transform: scale(1); } }
```

A crisp tool with one overshooting curve is a mismatch; an entrance starts from `scale(0.9–0.97)`, not `.5`.

**3. The public site's own button has an unnamed default curve, a 200ms press and no reduced-motion rule.** This file
is a separate document (the site's built-in pages); it cannot read the admin's tokens:

```css
/* src/web/templates/site/layout.html:30-32 — current */
.btn { font: inherit; font-weight: 600; display: inline-flex; align-items: center; justify-content: center; gap: 8px; height: 46px; padding: 0 20px; border: 0; border-radius: 10px;
  background: var(--ink); color: var(--bg); text-decoration: none; cursor: pointer; transition: transform .2s, opacity .2s; }
.btn:hover { opacity: .88; } .btn:active { transform: scale(.98); }
```

Nothing else in that file's `<style>` moves (no other `transition`, `animation`, `transform` or `@keyframes`; the one
template that fills `{% block style %}`, `site/home.html`, has an instant `.hello a:hover { opacity: .7; }` and no
motion).

## Target

```css
/* target — admin.css, the sign-in button */
.signin-form button { height: 46px; margin-top: 6px; border-radius: 10px; background: var(--ink); color: #fff; font-weight: 500;
  transition: transform var(--fast) var(--ease), background-color var(--fast) ease; }
.signin-form button:hover { background: #000; }
.signin-form button:active { transform: scale(.98); }

/* target — admin.css, the reduced-motion press list gains `.signin-form button` */
  :is(.btn, .btn2, .ib, .tagpick, .swatch, input, .pen-btn, .pt, .mini-btn, .cb, .hand-undo, .cpop button, .halt, .send, .signin-form button):active { transform: none; }

/* target — admin.css, the dot: same delay, the product's own curve, from nine tenths */
.art-dot { position: absolute; top: -13px; left: -13px; width: 30px; height: 30px; border-radius: 999px; background: var(--mark);
  box-shadow: 0 0 0 5px #fff, 0 6px 14px -4px rgba(16, 16, 24, .3); animation: art-dot .4s var(--ease) .95s both; }
@keyframes art-dot { from { opacity: 0; transform: scale(.9); } to { transform: scale(1); } }
```

```css
/* target — site/layout.html, replaces lines 30-32 */
/* The press and the hover keep the admin's pace and curve (its --fast and --ease), written out: this page cannot read them. */
.btn { font: inherit; font-weight: 600; display: inline-flex; align-items: center; justify-content: center; gap: 8px; height: 46px; padding: 0 20px; border: 0; border-radius: 10px;
  background: var(--ink); color: var(--bg); text-decoration: none; cursor: pointer; transition: transform .14s cubic-bezier(.23, 1, .32, 1), opacity .14s ease; }
.btn:hover { opacity: .88; } .btn:active { transform: scale(.98); }
@media (prefers-reduced-motion: reduce) { .btn { transition: opacity .14s ease; } .btn:active { transform: none; } }
```

Unchanged on purpose: `.art-draft`'s `animation: art-in 1.1s var(--ease) .15s both` stays. The sign-in page is a rare
screen, seen once per session, and a slow arrival of its one picture is a settled decision. The existing
`@media (prefers-reduced-motion: reduce) { .art-draft, .art-dot { animation: none; } }` (admin.css:767) already covers
the dot and stays as it is.

## Repo conventions to follow

- Tokens live in `src/web/admin.css` `:root`: `--ease: cubic-bezier(.23, 1, .32, 1)` and `--fast: .14s`. The sign-in
  page loads `admin.css` (`templates/login.html`), so both resolve there. Exemplar of the press pattern,
  `admin.css:1231-1234`: `.halt { … transition: background-color var(--fast) ease, transform var(--fast) var(--ease); }`
  (colour on `ease`, the press on `--ease`).
- `templates/site/layout.html` is another document: values are written out, with a comment naming the tokens they
  mirror.
- Reduced motion: movement is dropped, opacity and colour feedback stay.
- Comments are plain present-tense sentences. No TODOs, no commented-out code.

## Steps

1. `src/web/admin.css`: in the `.signin-form button` rule, replace
   `transition: transform .2s var(--ease), background .2s var(--ease);` with
   `transition: transform var(--fast) var(--ease), background-color var(--fast) ease;`.
2. `src/web/admin.css`: change `.signin-form button:active { transform: scale(.985); }` to
   `.signin-form button:active { transform: scale(.98); }`.
3. `src/web/admin.css`: find the reduced-motion rule ending in `:active { transform: none; }`. First check whether
   plan 013 has already been executed and added the button: `grep -n "signin-form button" src/web/admin.css`. If a
   reduced-motion rule already sets `transform: none` for `.signin-form button:active`, skip this step. Otherwise add
   `, .signin-form button` as the last entry of that `:is(…)` list, as in the target. If the rule has been rewritten
   into another shape, add `.signin-form button:active { transform: none; }` inside the same
   `@media (prefers-reduced-motion: reduce)` block and report it.
4. `src/web/admin.css`: in the `.art-dot` rule, replace `animation: art-dot .6s cubic-bezier(.3, 1.5, .5, 1) .95s both;`
   with `animation: art-dot .4s var(--ease) .95s both;`.
5. `src/web/admin.css`: replace the `@keyframes art-dot` line with
   `@keyframes art-dot { from { opacity: 0; transform: scale(.9); } to { transform: scale(1); } }`.
6. `src/web/templates/site/layout.html`: replace the `.btn { … }` rule and the `.btn:hover … .btn:active` line with
   the four target lines (comment, rule, hover/active line, reduced-motion line), in that place, before `.error`.

## Boundaries

- Do NOT touch the sign-in inputs' `transition: border-color .2s var(--ease), box-shadow .2s var(--ease)`
  (admin.css:738): it is dead code that plan 018 removes.
- Do NOT touch `.lang-switch a` (admin.css:728), `.art-draft`, `@keyframes art-in`, or anything outside the quoted
  rules. Do NOT touch `site/home.html` or the other site templates.
- Motion properties only: no markup, no text, no behaviour. No new dependencies.
- If a quoted rule is not found as quoted, STOP and report instead of improvising.

## Verification

- **Mechanical** (from the repository root):
  - `grep -n "scale(.985)\|cubic-bezier(.3, 1.5\|scale(.5)" src/web/admin.css` prints nothing.
  - `grep -c "prefers-reduced-motion" src/web/templates/site/layout.html` prints `1`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary and open `/admin/login` (signed out) in Chrome, window wider than 900px.
  - Press and hold the 登录 button: it gives a little and at once; releasing, it is back before the finger is. It
    should feel like every button inside the admin, not softer.
  - Reload and watch the yellow dot at the corner of the draft sheet: about a second in, it fades up and settles
    with no overshoot (Animations panel at 10%: its size only ever grows, from nine tenths to full, never past).
  - Open a built-in site page that has a button (the site's `/account/login` when a surface asks for sign-in):
    hover dims the button, a press gives; both at the same quick pace as the admin's buttons.
  - Rendering → "Emulate CSS prefers-reduced-motion: reduce": on both pages a press no longer scales; the admin
    button still darkens on hover and the site button still dims; the dot and the sheet are there at once.
- **Done when**: the mechanical commands pass, no bouncy curve is left in `admin.css`
  (`grep -n "1.5, .5" src/web/admin.css` is empty), and the three presses feel the same.
