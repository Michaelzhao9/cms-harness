# 018 — Motion housekeeping: remove what never runs, name the two paces, make the comments true

- **Status**: DONE (executed 2026-12-01: a0f8d37; the unused `.login` rules stay (a test asserts on them); `--fold` not added (folds are now a .15s/.2s pair))
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in
  `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`)
- **Severity**: LOW
- **Category**: Cohesion & tokens
- **Estimated scope**: 3 files (`src/web/admin.css`, `src/web/admin.js`, `src/web/templates/chat.html`), about 45
  lines touched, most of them deletions

**Execute this plan LAST, after every other animation plan.** The other plans will have changed these files, so
every item below is written as "find this exact text". If the text is absent or different, do NOT improvise: skip
that item, go on to the next, and list the skipped item in your report with what you found instead. Line numbers are
those of the working tree this was written against and will have drifted; search by the quoted text.

## Problem

Nothing here changes how the product looks or moves. It removes declarations that the cascade already replaces,
markup that is never shown, a duplicate keyframe, a possibly unused token and hand-typed values that repeat, and it
corrects comments that describe motion the code no longer has. Left alone, the next person reads `.16s` at line 405,
changes it, and nothing happens.

## Target

The same motion, from less code: one place sets each transition, two small duration tokens (`--pop: .16s`,
`--fold: .2s`) sit beside `--fast`, one rotation keyframe, one easing helper in JS, and comments that say what the
rules under them do.

## Repo conventions to follow

- Tokens live in `src/web/admin.css` `:root` blocks: `--ease`, `--ease-move`, `--ease-drawer` (line 8), `--vt`
  (`:root { --vt: .24s; }`), `--fast` (`:root { --fast: .14s; --ring: … }`). Extend these; never a parallel set.
- Comments are plain English sentences in the present tense that say what the thing does for the person using it.
  Read the two comments nearest to the one you are rewriting and keep their voice. No TODOs, no commented-out code.
- Specificity note used below: `:is(a, b)` weighs as its heaviest argument, so the rule
  `:is(.btn, .btn2, .ib, .txt, .tagpick, .radio, .tabs a, .menu .pop a, …)` weighs (0,2,1) and beats `.btn` (0,1,0).

## Steps

### a. Remove `transition` declarations that a later rule replaces

Before each removal, confirm the replacing rule is still in the file; if it is not, skip that removal.

Replacing rule 1 (must still list `.btn`, `.btn2` and `.tagpick`): the rule beginning
`:is(.btn, .btn2, .ib, .txt, .tagpick,` and setting `transition:`. Then:

1. Find
   ```css
   .btn, .btn2 { height: 32px; display: inline-flex; align-items: center; gap: 7px; border-radius: 10px; font-size: 13px; white-space: nowrap;
     transition: background .16s var(--ease), box-shadow .16s var(--ease), transform .08s var(--ease); }
   ```
   and make it
   `.btn, .btn2 { height: 32px; display: inline-flex; align-items: center; gap: 7px; border-radius: 10px; font-size: 13px; white-space: nowrap; }`
2. In the `.tagpick { display: inline-flex; …` rule, delete
   ` transition: background .15s var(--ease), color .15s var(--ease), box-shadow .15s var(--ease);` and nothing else.

Replacing rule 2: the rule beginning `:is(input, select, textarea).in, .signin-form input` and setting
`transition: border-color var(--fast) ease, box-shadow var(--fast) ease;` (same weight as the two below, later in the
file). Then:

3. Find
   ```css
   :is(input, select, textarea).in { width: 100%; height: 34px; padding: 0 12px; border: 1px solid var(--rule); border-radius: 10px; background: #fff; font-size: 13px;
     transition: border-color .16s var(--ease), box-shadow .16s var(--ease); }
   ```
   and make it
   `:is(input, select, textarea).in { width: 100%; height: 34px; padding: 0 12px; border: 1px solid var(--rule); border-radius: 10px; background: #fff; font-size: 13px; }`
4. In `.signin-form input { height: 46px; border-radius: 10px; border-color: var(--rule); transition: border-color .2s var(--ease), box-shadow .2s var(--ease); }`
   delete ` transition: border-color .2s var(--ease), box-shadow .2s var(--ease);`.

### b. Remove the unused `.login` rules

Verify first: `grep -rn 'class="[^"]*login' src/web/templates` prints nothing, and
`grep -n "login" src/web/admin.js src/web/preview.js src/web/ops.js` prints nothing (the `"login"` strings in
`src/check.rs`, `src/pages.rs`, `src/web/members.rs`, `src/web/mod.rs` are route and door names, not classes). If
either prints a class use, skip item b.

5. Delete these nine lines (the sign-in page is `.signin-*` now; `templates/login.html` uses none of these):
   ```css
   .login { margin: max(40px, calc(50vh - 230px)) auto 40px; width: min(360px, 100% - 32px); padding: 40px 32px;
     background: #fff; border-radius: 20px; box-shadow: var(--shadow); text-align: center; }
   .login h1 { margin: 12px 0 24px; font-size: 22px; letter-spacing: -.01em; }
   .login .error { margin: -8px 0 16px; padding: 10px 14px; border-radius: 14px; background: #fdecea; text-align: left; font-size: 13px; }
   .login .who { margin: -12px 0 20px; }
   .login form { display: grid; gap: 8px; text-align: left; }
   .login button { margin-top: 12px; height: 38px; border-radius: 999px; background: var(--ink); color: #fff; font-weight: 500;
     transition: transform .2s var(--ease); }
   .login button:active { transform: scale(.98); }
   ```
   Keep the `.plain` and `.who` rules above them.
6. Delete the line `.login .logo { display: block; margin: 0 auto; }`.
7. In the selector `:is(input, select, textarea).in, .signin-form input, .login input {` delete `, .login input`.

### c. Remove the spinner that is never shown

`.spin` lives inside `.status`, and every state hides it: docked by `.chat-docked .status :is(.spin, .stop)`,
the bar by `.chat-floating.busy .status :is(.spin, .stop)` (and `.status` is `display: none` when not busy), the
round button by `.chat-mini .composer { display: none; }`. The shell always carries one of the three classes
(`templates/base.html:15`, `src/web/admin.rs:151`), with or without the script. Verify:
`grep -rn "spin" src/web/admin.js src/web/preview.js src/web/templates | grep -v hcspin` prints only
`templates/chat.html` with `<span class="spin" aria-hidden="true"></span>`; `grep -rn 'class=\\"spin' tests` prints
nothing. If anything else uses it, skip item c.

8. `src/web/templates/chat.html`: delete the line `<span class="spin" aria-hidden="true"></span>` (the one markup
   change of this plan).
9. `src/web/admin.css`: delete
   ```css
   .spin { flex-shrink: 0; width: 16px; height: 16px; border-radius: 999px; background: conic-gradient(from 0deg, transparent, var(--mark));
     mask: radial-gradient(farthest-side, transparent calc(100% - 2.5px), #000 calc(100% - 2px)); animation: hcspin 1s linear infinite; }
   ```
   Keep `@keyframes hcspin` (the round button's ring uses it).
10. Change `.chat-docked .status :is(.spin, .stop) { display: none; }` to `.chat-docked .status .stop { display: none; }`
    and `.chat-floating.busy .status :is(.spin, .stop) { display: none; }` to
    `.chat-floating.busy .status .stop { display: none; }`.

### d. One rotation keyframe

11. Confirm both exist and are the same: `@keyframes hcspin { to { transform: rotate(360deg); } }` and
    `@keyframes hc-turn { to { transform: rotate(360deg); } }`. In the `.halt .halo` rule replace `animation: hc-turn`
    with `animation: hcspin` (leave its duration and the rest as found). Delete the `@keyframes hc-turn` line.
    `grep -rn "hc-turn" src/web` must then print nothing.

### e. `--ease-move`, only if still unused

12. `grep -rn "var(--ease-move)" src/web`. If it prints nothing, delete
    ` --ease-move: cubic-bezier(.77, 0, .175, 1);` from the `:root` line that defines `--ease`. If it prints any use
    (plans 010 and 012 were expected to add some), leave the token.

### f. Hand-typed curves in `admin.js`

13. `grep -n "easeOut" src/web/admin.js`. If there is no helper of that name, STOP this item: do not write one
    (plans 019/010 own it), leave the strings, report it, and go on to item g. If it exists, read its definition
    and one place that already calls it, then `grep -n "cubic-bezier(.23, 1, .32, 1)" src/web/admin.js` and replace
    every hit outside the helper's own body with the same expression existing callers use for `easing:` (at the
    time of writing the hits were in `dismiss()`, `{ duration: 180, easing: 'cubic-bezier(.23, 1, .32, 1)' }`, and
    in the pending-count animation, `{ duration: 200, easing: 'cubic-bezier(.23, 1, .32, 1)' }`). Change nothing else
    in those calls. Afterwards the grep shows the literal only inside the helper.

### g. Two duration tokens

14. Change `:root { --fast: .14s; --ring: 0 0 0 3px rgba(0, 0, 0, .08); }` to
    `:root { --fast: .14s; --pop: .16s; --fold: .2s; --ring: 0 0 0 3px rgba(0, 0, 0, .08); }`.
15. `--pop` (a menu, a bar or a small card arriving). Replace `.16s` with `var(--pop)` in exactly these, each found
    by its quoted text:
    - `.cbar:not([hidden]) { animation: hc-rise .16s var(--ease);`
    - `.cpop { animation: hc-drop .16s var(--ease);`
    - `.newpage` rule: `animation: hc-rise .16s var(--ease); }`
    - `.menu[open] > .pop { animation: pop-in .16s var(--ease); }`
    - `.menu.upd[open] > .pop { animation: hc-rise .16s var(--ease);`
    - `.chat-floating .chat.open :is(.log, .chat-bar) { transition: opacity .16s ease, translate .2s var(--ease); }`:
      the `opacity .16s` only; its `translate .2s` stays (an arrival's travel, neither a fold nor a caret).
16. `--fold` (what folds open, and the caret that turns with it). Replace `.2s` with `var(--fold)` in exactly these:
    - `.nav .group > summary > .icon:last-child { … transition: transform .2s var(--ease); …`
    - `.nav .surface > details > summary > .icon { transition: transform .2s var(--ease); …`
    - `.steps summary .icon { transition: transform .2s var(--ease); }`
    - `.set > summary > .icon { color: var(--ink-3); transition: transform .2s var(--ease); }`
    - `.shell details:not(.menu)::details-content { … transition: block-size .2s var(--ease), content-visibility .2s allow-discrete; }`
      (both `.2s`)
    - `.navburger .icon { transition: transform .2s var(--ease); }`
    - `.shell .nav { overflow: clip; transition: block-size .2s var(--ease); }`
    - `.nav > :not(.brand) { transition: display .2s allow-discrete; }`
17. Leave alone (one-off values): the sign-in art (`art-in`, `art-dot`), `.lang-switch a`, the spinners and rings
    (`hcspin`, `hcpulse`, `hc-glint`), `--vt` and everything built from it, `.pen-tools` (`.18s`), `.note`
    (`hc-settle .2s`), `.toast`, `.fcard .pic img` (`.25s`), the switch (`.15s`), the menu's `.1s` close, and every
    value another plan added. Then run `grep -n "[ (]\.16s\|[ (]\.2s" src/web/admin.css`: each remaining hit must be
    on this leave-alone list or come from another plan; report any hit that is neither, without changing it.

### h. The reduced-motion list names selectors with no transition

18. Find the line (inside `@media (prefers-reduced-motion: reduce)`)
    ```css
      :is(.btn, .btn2, .ib, .txt, .tagpick, .radio, .tabs a, .nav .item, .nav .sub, .menu .pop a, .set > summary, .swatch, .seg button, .in, input, .table tbody tr) { transition: none; }
    ```
    If plan 013 has rewritten it (the text differs), skip. Otherwise confirm no rule gives `.nav .item`, `.nav .sub`
    or `.table tbody tr` a `transition` (`grep -n "\.nav \.item.*transition\|\.nav \.sub.*transition\|tbody tr.*transition" src/web/admin.css`
    prints only this line) and make it
    ```css
      :is(.btn, .btn2, .ib, .txt, .tagpick, .radio, .tabs a, .menu .pop a, .set > summary, .swatch, .seg button, .in, input) { transition: none; }
    ```

### i. Comments that must say what the code now does

For each: find the quoted comment, run the check, and rewrite only if the check says it is untrue. If the code
matches neither outcome given, write one plain sentence saying what the rules under the comment do, and report it.

19. The view-transition header:
    ```css
       One motion, one pace (--vt) and one curve for everything that moves with it: the sidebar's edge, the chat and
       the work area travel together. Going from page to page is not one of them: that is immediate. admin.js runs
    ```
    Check: `grep -n "view-transition-group" src/web/admin.css`. True if only `::view-transition-group(*)` sets
    `animation-duration` (to `var(--vt)`) and `animation-timing-function` (to one curve). If a named group has its
    own duration or curve (plan 008), replace the first sentence with one that names them, in this shape:
    `One motion at one pace (--vt): the sidebar's edge, the chat and the work area travel together, <which part> on <which token>, the rest on <which token>.`
20. The finish header (only if item g was done). Replace
    ```css
       chosen is ink. One pace for all of it (--fast), so nothing feels quicker or slower than its neighbour. */
    ```
    with
    ```css
       chosen is ink. One pace for all of it (--fast), so nothing feels quicker or slower than its neighbour. Two more
       paces are named beside it for what arrives or opens: --pop for a menu, a bar or a small card coming in, --fold
       for what folds open and the caret that turns with it. */
    ```
21. The conversation's box:
    ```css
       being done is said in one quiet line above the box; the ring is the only thing that moves. */
    ```
    Check: `grep -n "animation: hc-glint" src/web/admin.css`. If it prints nothing, the sentence is true: leave it.
    If the word above the box still glints, replace the line with
    `   being done is said in one quiet line above the box; the ring turns and the word for the work glints. */`
22. The arrivals header:
    ```css
       A note settles in from where it sits, a toast comes up and leaves the way it came (admin.js); a page itself
       is there at once.
       All of it at one gentle ease, and none of it for people who asked for less. */
    ```
    Check `dismiss()` in `admin.js`. If it still animates `height` to `'0px'` while fading, replace the first two
    lines with
    ```css
       A note settles in from where it sits; a toast comes up, and when it leaves it fades while the room it took
       closes (admin.js); a page itself is there at once.
    ```
    If plan 010 gave it another exit, say that exit in the same clause instead.
23. `admin.js`, above `function dismiss(t)`:
    ```js
    /** Takes a note off the screen the way it came, quicker, and closes the room it took so the ones above it
     * settle down instead of jumping. */
    ```
    If the comment differs (plan 010 rewrote it), skip. If the body still fades and collapses the height, make it
    ```js
    /** Takes a note off the screen: it fades while the room it took closes, so the ones above it settle down
     * instead of jumping. For people who asked for less motion it is simply gone. */
    ```

## Boundaries

- No change to how anything looks or moves. If a removal changes a computed style, you removed a live rule: undo it
  and report.
- Markup: only the one `<span class="spin">` line in `templates/chat.html`. The `.stop` button and its rules stay.
- Do NOT touch `preview.css`, `preview.js`, `ops.css`, `ops.js`, `templates/site/layout.html`.
- Do NOT create the `easeOut()` helper, new keyframes or tokens other than `--pop` and `--fold`.
- No new dependencies. No user-visible text.

## Verification

- **Mechanical** (from the repository root):
  - `node --check src/web/admin.js` prints nothing.
  - `grep -n "\.login\|hc-turn\|\.spin" src/web/admin.css` prints nothing (for the items that were not skipped).
  - `grep -c "var(--pop)" src/web/admin.css` prints `6` and `grep -o "var(--fold)" src/web/admin.css | wc -l` prints
    `9` (less by the count of bullets you had to skip).
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check** (the point is that nothing changed): run the built binary and open `/admin` in Chrome.
  - In DevTools → Elements → Computed, read `transition` on a `.btn`, a `.btn2`, a `.tagpick` (a People page), an
    `input.in` and the sign-in page's email field: each is the `var(--fast)` list it was before, not `all 0s`.
  - Hover and press a button, focus a field, open a menu, the element bar and the "+" card, fold a sidebar group
    and a settings row, open the conversation above the floating bar: each moves exactly as before. Animations panel
    at 10%: the menu takes .16s, the fold and its caret .2s.
  - Start a turn (or add the class `busy` to `.shell` in Elements): the ring around the stop button still turns in
    all three chat sizes, and no small spinner appears beside the status line.
  - Sign-in page: looks unchanged.
  - Rendering → "Emulate CSS prefers-reduced-motion: reduce": hovers still change colour at once, presses do not
    scale, folds open at once.
- **Done when**: the mechanical commands pass, the feel check finds no difference, and the report lists every
  skipped item with the text found in its place.
