# 013 — Reduced motion keeps the fades

- **Status**: DONE (executed 2026-12-01: 9bd9551; the floating log left out: plan 020 already fades it under reduced motion)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: MEDIUM
- **Category**: Accessibility
- **Estimated scope**: 1 file (`src/web/admin.css`), about 20 changed lines
- **Order**: execute AFTER plans 010, 011 and 020 (012 and 015 may come before or after). They change some of the
  rules below, so the quotes here show the rules as they are at the commit stamp: find every rule by its SELECTOR,
  not by its line or its exact values, and if a selector named in a step is not found, STOP and report.

## Problem

For people who ask their system for less motion, the admin does two wrong things: it takes away fades and colour
changes that move nothing, and it leaves some movement in.

(a) One rule switches every transition off on most controls, so hover, focus-ring and chosen-state colours snap.
Three of its names (`.nav .item`, `.nav .sub`, `.table tbody tr`) have no transition any more. The rule after it
is meant to take the press scale off, but it LOSES to the press rule it answers: the press rule's selector weighs
(0,3,0) because of `.cb:not(.size)`, this one (0,2,1). So with reduced motion buttons still shrink under a press
(checked in Chromium 156: only `input` and `.halt` are actually stilled by it).

```css
/* src/web/admin.css:1043 — current (the press) */
:is(.btn, .btn2, .ib, .tagpick, .swatch, .pen-btn, .pt, .mini-btn, .cb:not(.size), .hand-undo, .cpop button):active { transform: scale(.97); }
/* src/web/admin.css:1116 — current */
@media (prefers-reduced-motion: reduce) {
  :is(.btn, .btn2, .ib, .txt, .tagpick, .radio, .tabs a, .nav .item, .nav .sub, .menu .pop a, .set > summary, .swatch, .seg button, .in, input, .table tbody tr) { transition: none; }
  :is(.btn, .btn2, .ib, .tagpick, .swatch, input, .pen-btn, .pt, .mini-btn, .cb, .hand-undo, .cpop button, .halt, .send):active { transform: none; }
  .nav summary > .icon, .steps summary .icon, .navburger .icon { transition: none; }
}
```

(b) This guard is never reached, because `animate()` in `admin.js` does not start a view transition when `calm()`
is true. It is harmless and stays, as a second lock: change nothing.

```css
/* src/web/admin.css:895 — current, KEEP */
@media (prefers-reduced-motion: reduce) {
  ::view-transition-group(*), ::view-transition-old(*), ::view-transition-new(*) { animation: none !important; }
  .pen-tools, .cbar, .cpop { animation: none !important; }
}
```

(c) A toast, a note, a menu and the conversation above the floating bar have their entrance only under
`no-preference`, so with reduced motion they pop in with no fade at all.

```css
/* src/web/admin.css:1318 — current (plan 010 adds `transform-origin: right bottom;` to the .toast line) */
@media (prefers-reduced-motion: no-preference) {
  .toast { animation: hc-note-in .28s var(--ease) both; }
  .note { animation: hc-settle .2s var(--ease) both; }
  /* (Not inside the conversation, which is drawn again as the answer comes: it would start over each time.) */
  [data-log] .note { animation: none; }
…
@keyframes hc-settle { from { opacity: 0; transform: translateY(6px); } }
@keyframes hc-note-in { from { opacity: 0; transform: translateY(10px) scale(.98); } }

/* src/web/admin.css:1106 — current, inside a no-preference block (plan 011 rewrites the first two and adds
   `.menu > .pop` rules; plan 020 may rewrite the last two) */
    .menu::details-content { opacity: 0; pointer-events: none; transition: opacity .1s ease, content-visibility .1s allow-discrete; }
    .menu[open]::details-content { opacity: 1; pointer-events: auto; transition-duration: 0s; }
  .chat-floating .chat.open :is(.log, .chat-bar) { transition: opacity .16s ease, translate .2s var(--ease); }
  @starting-style { .chat-floating .chat.open :is(.log, .chat-bar) { opacity: 0; translate: 0 8px; } }
```

(d) The ring round the small chat button keeps turning at full speed; the ring round the stop button is slowed.

```css
/* src/web/admin.css:291 — current (end of the .mini-btn .ring rule) */
  mask: radial-gradient(farthest-side, transparent calc(100% - 3px), #000 calc(100% - 2.5px)); animation: hcspin 1.1s linear infinite; }
/* src/web/admin.css:1251 — current */
@media (prefers-reduced-motion: reduce) { .halt .halo { animation-duration: 2.4s; } }
```

(e) Three presses have no reduced-motion rule at all:

```css
/* src/web/admin.css:745, :1023, :1364 — current */
.signin-form button:active { transform: scale(.985); }
.tally a:active { transform: scale(.98); }
.nav .updbtn:active { transform: scale(.96); }
```

## Target

With reduced motion, nothing moves, grows, shrinks or unrolls; opacity and colour changes stay.

```css
/* src/web/admin.css — target: the block quoted in (a). The `transition: none` rule is DELETED, not replaced:
   the only transform these controls ever get is the press scale, which the next rule takes off, so their
   transitions have no movement left to ease and their colours fade as for everyone. (A `transition-property`
   override was considered and rejected: it would pair the wrong curve with the wrong property wherever a
   control lists three or two transitions.) The press rule gets three more names and `!important`, which is
   what makes it win. Names that other plans (012, 015) have added to or removed from its list STAY: only append
   the three names and the word. */
@media (prefers-reduced-motion: reduce) {
  /* Nothing gives under a press for people who asked for less motion; colours still fade as for everyone.
     (Important, because the press rules it answers are more specific than this list.) */
  :is(.btn, .btn2, .ib, .tagpick, .swatch, input, .pen-btn, .pt, .mini-btn, .cb, .hand-undo, .cpop button, .halt, .send, .signin-form button, .tally a, .nav .updbtn):active { transform: none !important; }
  .nav summary > .icon, .steps summary .icon, .navburger .icon { transition: none; }
  /* A menu still fades in and out, where it stands, without growing. */
  @supports selector(::details-content) {
    .menu::details-content { opacity: 0; pointer-events: none; transition: opacity .1s ease, content-visibility .1s allow-discrete; }
    .menu[open]::details-content { opacity: 1; pointer-events: auto; transition-duration: .15s; }
    /* What the keyboard opens or closes is there or gone at once, as for everyone. */
    .keys .menu::details-content, .menu:has(> summary:focus-visible)::details-content { transition: none; }
  }
}
```

(The menu's fade is a transition on `::details-content`, as plan 011 does it for everyone, not a keyframe on the
`.pop`: the content of a closed `<details>` is skipped by the browser and keeps its old style, so a keyframe
there is not reliably played again on the second opening. `.keys` is the mark plan 002 puts on the page for a
keyboard action; if 002 has not run the selector simply never matches.)

```css
/* src/web/admin.css — target: added directly after the line `@keyframes hc-note-in …` */
/* For people who asked for less motion the same things arrive without moving: they fade in where they are. */
@keyframes hc-fade { from { opacity: 0; } }
@media (prefers-reduced-motion: reduce) {
  .toast, .note, .chat-floating .chat.open :is(.log, .chat-bar) { animation: hc-fade .15s ease both; }
  [data-log] .note { animation: none; }
  .keys .chat-floating .chat.open :is(.log, .chat-bar) { animation: none; }
}

/* src/web/admin.css — target: (d) */
@media (prefers-reduced-motion: reduce) { .halt .halo, .mini-btn .ring { animation-duration: 2.4s; } }
```

(b) is unchanged. The toast's EXIT under reduced motion is plan 010's (`dismiss()` fades it for 120ms).

## Repo conventions to follow

- Movement sits inside `@media (prefers-reduced-motion: no-preference) { … }` or gets a
  `@media (prefers-reduced-motion: reduce)` counterpart next to it. Exemplar already in the file:
  `@media (prefers-reduced-motion: reduce) { .halt .halo { animation-duration: 2.4s; } }` (slower, not stopped,
  because the ring says work is going on).
- `!important` is already this file's way to make a reduced-motion rule win (the block quoted in (b)).
- Hover and colour changes use the keyword `ease`; durations for them are short (`--fast: .14s`).
- Comments are plain present-tense sentences about what the person sees and why.

## Steps

1. Preconditions. `grep -c "pop-in" src/web/admin.css` must print `0` (plan 011 ran) and
   `grep -c "blur(22px)" src/web/admin.css` must print `0` (plan 010 ran). Open `plans/020-*.md`: if it still
   says `Status: TODO`, or a grep fails, STOP and report.
2. (a) In the reduced-motion block that contains `.nav summary > .icon, .steps summary .icon, .navburger .icon`,
   delete the whole rule whose declaration is `{ transition: none; }` and whose selector starts
   `:is(.btn, .btn2, .ib, .txt, .tagpick, .radio,` (with or without `input, ` in it).
3. (a)+(e) In the same block, in the rule that ends `:active { transform: none; }`: append
   `, .signin-form button, .tally a, .nav .updbtn` inside the `:is( … )` after the last name already there (skip
   any of the three that is already listed), change the declaration to `transform: none !important;`, and put the
   Target comment above it.
4. (c) At the end of that same block, before its closing `}`, add the `@supports selector(::details-content)`
   group from Target (comment included).
5. (c) Find `@keyframes hc-note-in`. Directly after that line add the comment, `@keyframes hc-fade` and the
   `@media (prefers-reduced-motion: reduce) { … }` block from Target. First confirm the conversation is still
   opened from `display: none`: the rules `.chat-floating .chat-bar, .chat-floating .log { display: none; }` and
   `.chat-floating .chat.open .log { display: flex; …` must both exist. If plan 020 has removed either, leave
   `.chat-floating .chat.open :is(.log, .chat-bar)` and the `.keys …` line out of the new block and report it.
6. (d) Replace `@media (prefers-reduced-motion: reduce) { .halt .halo { animation-duration: 2.4s; } }` with the
   Target line.

## Boundaries

- Do NOT touch `src/web/ops.css` (plan 014), `src/web/templates/site/layout.html` (plan 017), `preview.css`,
  `preview.js` or `admin.js`.
- Do NOT change anything inside a `@media (prefers-reduced-motion: no-preference)` block.
- Do NOT remove the view-transition guard quoted in (b), and do NOT stop the rings (they are slowed, not stopped).
- Do NOT touch the other reduced-motion rules of the file (`.set > summary > .icon`, `.review .change`,
  `.cfg .editor .check …`, `.newpage`, the sign-in picture, the status word): they are not this plan's.
- No markup changes, no new dependencies. If a step does not match the code you find, STOP and report.

## Verification

- **Mechanical**, from the repository root:
  - `grep -c "{ transition: none; }" src/web/admin.css` is 1 lower than before step 2.
  - `grep -c "transform: none !important" src/web/admin.css` prints `1`; `grep -c "hc-fade" src/web/admin.css`
    prints `2`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome, DevTools → Rendering → "Emulate CSS
  prefers-reduced-motion: reduce", Animations panel → 10% playback.
  - Hold the mouse down on a dark button, a white button, an icon button, a tag pill, the pen, the yellow update
    button (if shown), a tally card on a People page, and the sign-in button on `/login`: NONE shrinks. (Before
    this plan the dark and white buttons did.)
  - Hover a button, a tab, a settings row; focus a field: the colour and the ring still fade (about .14s); they
    do not snap.
  - Open a menu with the mouse (the preview-width menu): it fades in without growing or sliding, and fades out.
    Open it with Enter on its focused button, close with Escape: there and gone at once.
  - A page that shows a note (save a setting): the note fades in and does not rise. A toast (see plan 010's feel
    check for how to raise one) fades in and does not rise.
  - Floating chat: press the bar to open the conversation: it fades in and does not come up.
  - Mini chat while a turn runs: the ring round the button turns slowly (one turn in 2.4s).
  - Fold the sidebar, change the chat's size: both happen at once (guard (b) and `calm()`).
  - Switch the emulation off: every entrance moves again exactly as before this plan.
- **Done when**: with reduced motion nothing on these screens changes position or size, every fade listed above
  is still there, and all checks pass.
