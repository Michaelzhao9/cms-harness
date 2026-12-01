# 020 — Let the floating log leave the way it came, and let the composer settle when the answer is done

- **Status**: DONE (executed 2026-12-01: 2a7c44a)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css` and `src/web/admin.js`; if the quoted code is not found, STOP)
- **Severity**: MEDIUM
- **Category**: Missed opportunities
- **Estimated scope**: 1 file (`src/web/admin.css`, ~35 lines changed or added). No JS, no markup.

## Problem

**1. The floating chat's log enters but has no exit.** `openLog(open)` (`src/web/admin.js:182`) toggles `.open`
on the chat. Closed, the heading and the log are `display: none`; open, they get `display: flex` and their
whole layout from the same selectors:

```css
/* src/web/admin.css:251-260 — current */
.chat-floating .chat { left: calc(var(--navw) + (100vw - var(--navw)) / 2); bottom: 20px; transform: translateX(-50%); width: min(500px, calc(100vw - var(--navw) - 48px));
  display: flex; flex-direction: column; gap: 10px; }
.chat-floating .chat-bar, .chat-floating .log { display: none; }
.chat-floating .chat.open .chat-bar { display: flex; min-height: 48px; padding: 0 10px 0 9px; }
.chat-floating .chat.open .log { display: flex; max-height: min(52vh, 480px); padding: 2px 20px 20px; }
.chat-floating .chat.open { gap: 0; }
html:not(.js) .chat-floating .chat.has-log .log { display: flex; max-height: 40vh; padding: 14px 20px 20px; margin-bottom: 10px; border-radius: 20px; }
.chat-floating .log, .chat-floating .chat.open .chat-bar { background: linear-gradient(180deg, rgba(255, 255, 255, .78), rgba(255, 255, 255, .66)); backdrop-filter: blur(22px) saturate(1.8); }
.chat-floating .chat.open .chat-bar { border-radius: 24px 24px 0 0; }
.chat-floating .chat.open .log { margin-bottom: 8px; border-radius: 0 0 24px 24px; box-shadow: 0 24px 48px -18px rgba(16, 16, 24, .32); }
```

```css
/* src/web/admin.css:1110-1112 — current, inside @media (prefers-reduced-motion: no-preference) */
  /* The conversation above the floating bar comes up out of the bar. */
  .chat-floating .chat.open :is(.log, .chat-bar) { transition: opacity .16s ease, translate .2s var(--ease); }
  @starting-style { .chat-floating .chat.open :is(.log, .chat-bar) { opacity: 0; translate: 0 8px; } }
```

```css
/* src/web/admin.css:1183 and 1272-1274 — current, inside @media (max-width: 860px) blocks */
  .chat-floating .chat.open .log { max-height: min(60vh, 520px); padding: 2px 16px 16px; }
  .chat-floating .log, .chat-floating .chat.open .chat-bar { background: #fff; backdrop-filter: none; }
  .chat-floating .chat.open .log { box-shadow: 0 0 0 1px rgba(16, 16, 24, .06), 0 24px 48px -18px rgba(16, 16, 24, .32); }
  .chat-floating .chat.open .chat-bar { box-shadow: 0 -1px 0 rgba(16, 16, 24, .06), 1px 0 0 rgba(16, 16, 24, .06), -1px 0 0 rgba(16, 16, 24, .06); }
```

Closing it (the caret button, `[data-log-close]`) makes it vanish in one frame. A plain exit transition would not
do: padding, radius, background and the chat's `gap` all live on `.open` selectors, so the log would lose its
shape while it fades. The entrance also runs opacity on `ease` for .16s and translate on `var(--ease)` for .2s:
two properties of one motion out of step.

**2. When the answer finishes the composer jumps.** `setRunning(false)` (`admin.js:462`) removes `.busy` from the
shell, and in one frame the status row goes away, and the stop button and the send button swap by `display`:

```css
/* src/web/admin.css:235-236, 1231-1232, 1237-1238, 1242-1244, 1248 — current */
.status { display: none; align-items: center; gap: 10px; min-height: 30px; }
.busy .status { display: flex; }
.halt { position: relative; flex: none; width: 30px; height: 30px; display: none; align-items: center; justify-content: center; border-radius: 999px; background: rgba(0, 0, 0, .06); color: var(--ink);
  transition: background-color var(--fast) ease, transform var(--fast) var(--ease); }
.busy .composer .halt { display: flex; }
.busy .composer .send { display: none; }
.chat-floating .halt { width: 42px; height: 42px; margin-left: 6px; }
.chat-floating.busy .composer .input { display: flex; }
.chat-floating.busy .composer .input > :not(.tools), .chat-floating.busy .composer .tools > :not(.halt) { display: none; }
.send { transition: background-color var(--fast) ease, transform var(--fast) var(--ease), opacity var(--fast) ease; }
```

Markup (`src/web/templates/chat.html:30-54`): the composer is a column (`gap: 6px`) of `.status` then `.input`;
`.send` and `.halt` are the last two children of `.tools`, a row with `gap: 2px`. In the docked panel
(`.chat-docked .status { min-height: 26px; }`) the box loses 32px of height at once. Docked, both buttons are
30px; in the floating bar the send button is 34px with `margin-left: 4px`, the stop button 42px.

## Target

**1.** The layout of the heading and the log moves to selectors that hold open or closed, so only `display`,
`opacity` and `translate` differ between the two states. Entrance: opacity `0 → 1` and `translate: 0 8px → none`,
both `180ms var(--ease)`. Exit: the mirror, `120ms var(--ease)`, with `display` held until it is over
(`transition-behavior: allow-discrete`; a browser without it closes at once, as today). Reduced motion: no
translate, a `120ms` fade both ways. Without the script (`html:not(.js)`) the log looks exactly as it does now.
While the chat changes size (`.vt-chat`) the log has no transition of its own.

**2.** The send and stop buttons stand in one place and crossfade: `opacity`, `var(--fast)` (140ms), `var(--ease)`,
kept with reduced motion (no movement in it). The one not in use is `visibility: hidden` once its fade is over
(`visibility 0s linear var(--fast)`), so Tab never reaches it, and `pointer-events: none` from the first frame;
its ring is paused. In the floating bar the 42px stop button is centred on the 34px send button, which puts it
4px further right than today (3px from the bar's edge all round). The docked status row opens and closes its
height over `160ms var(--ease)` with `interpolate-size` (as the folds do), fading with it; where that is not
supported, or with reduced motion, it changes at once as today. Left instant on purpose: in the floating bar the
status text and the text box still swap by `display` (they are two rows of different content in one 48px bar; a
crossfade would need them stacked, which is layout work, not motion).

Not changed here: these two surfaces blur what is behind them by 22px while they fade (`blur(22px)`, line ~258);
plan 010 lowers it. Keep whatever value is on that line.

## Repo conventions to follow

- Tokens: `--ease`, `--fast: .14s` (`admin.css` `:root`). Entry without script is `@starting-style`, written as a
  separate block after the rule (see the current lines 1111-1112 quoted above).
- Heights that open and close use `interpolate-size`, inside the existing
  `@media (prefers-reduced-motion: no-preference) { @supports (interpolate-size: allow-keywords) { :root { interpolate-size: allow-keywords; } … } }`
  (~line 1099); exemplar: `.shell details:not(.menu)::details-content { … transition: block-size .2s var(--ease), content-visibility .2s allow-discrete; }`.
- `admin.js` marks the root `vt-chat` while the chat changes size; CSS hangs rules on `.vt-chat`.
- Comments: present-tense English sentences about what the person sees.

## Steps

All in `src/web/admin.css`. Find each piece by its quoted text; earlier plans may have moved lines.

1. Replace the ten lines quoted first in Problem (from `.chat-floating .chat { left:` through
   `.chat-floating .chat.open .log { margin-bottom: 8px; …}`) with the following. On the `background` line keep the
   declarations exactly as found (plan 010 may have changed `blur(22px)` to `blur(16px)`); only its selector changes.

```css
.chat-floating .chat { left: calc(var(--navw) + (100vw - var(--navw)) / 2); bottom: 20px; transform: translateX(-50%); width: min(500px, calc(100vw - var(--navw) - 48px));
  display: flex; flex-direction: column; gap: 0; }
/* The heading and the log are laid out the same open or closed (closed, they are not shown at all), so they keep
   their shape while they come and go: only `display`, `opacity` and `translate` differ. */
.chat-floating .chat-bar, .chat-floating .log { display: none; }
.chat-floating .chat-bar { min-height: 48px; padding: 0 10px 0 9px; border-radius: 24px 24px 0 0; }
.chat-floating .log { max-height: min(52vh, 480px); padding: 2px 20px 20px; margin-bottom: 8px; border-radius: 0 0 24px 24px; box-shadow: 0 24px 48px -18px rgba(16, 16, 24, .32); }
html:not(.js) .chat-floating .chat.has-log .log { display: flex; max-height: 40vh; padding: 14px 20px 20px; margin-bottom: 20px; border-radius: 20px; box-shadow: none; }
.chat-floating .log, .chat-floating .chat-bar { background: linear-gradient(180deg, rgba(255, 255, 255, .78), rgba(255, 255, 255, .66)); backdrop-filter: blur(22px) saturate(1.8); }
/* They fade in above the bar and fade out again, quicker (where motion is welcome they also rise out of the bar
   and sink back into it: under "folding", further down). */
.chat-floating :is(.chat-bar, .log) { transition: opacity .12s var(--ease), translate .12s var(--ease), display .12s; transition-behavior: allow-discrete; }
.js .chat-floating .chat:not(.open) :is(.chat-bar, .log) { opacity: 0; }
.chat-floating .chat.open :is(.chat-bar, .log) { display: flex; transition-duration: .18s; }
@starting-style { .chat-floating .chat.open :is(.chat-bar, .log) { opacity: 0; } }
@media (prefers-reduced-motion: reduce) { .chat-floating .chat.open :is(.chat-bar, .log) { transition-duration: .12s; } }
```

   (`gap` is 0 in both states now: closed, the bar is the chat's only child in the flow. Without the script the
   log's `margin-bottom` grows from 10px to 20px to make up for the gap, and `box-shadow: none` keeps it as flat
   as it is today.)

2. In the `@media (prefers-reduced-motion: no-preference)` block, replace the comment
   `/* The conversation above the floating bar comes up out of the bar. */`, the line that begins
   `.chat-floating .chat.open :is(.log, .chat-bar) { transition:` (whatever its durations are by now) and the
   `@starting-style { .chat-floating .chat.open :is(.log, .chat-bar) { opacity: 0; translate: 0 8px; } }` line with:

```css
  /* The conversation above the floating bar comes up out of the bar, and sinks back into it when it is closed. */
  .js .chat-floating .chat:not(.open) :is(.log, .chat-bar) { translate: 0 8px; }
  @starting-style { .chat-floating .chat.open :is(.log, .chat-bar) { translate: 0 8px; } }
  /* (When the chat itself is changing size, the conversation comes and goes with that one motion, not its own.) */
  .vt-chat .chat-floating :is(.log, .chat-bar) { transition-property: none; }
```

   If plan 001 has left a line `.vt-chat .chat-floating .chat.open :is(.log, .chat-bar) { transition: none; }` (with
   a comment above it) right after, delete that line and its comment: the new `.vt-chat` line covers it. If plan
   002 has left a line containing `.keys .chat-floating .chat.open :is(.log, .chat-bar) { transition: none; }`,
   leave it as it is.

3. Run `grep -n "hc-fade" src/web/admin.css`. If it shows a rule
   `.toast, .note, .chat-floating .chat.open :is(.log, .chat-bar) { animation: hc-fade .15s ease both; }` (plan 013),
   change its selector to `.toast, .note`; and if the line
   `.keys .chat-floating .chat.open :is(.log, .chat-bar) { animation: none; }` is there, change `animation: none` to
   `transition: none`. If grep prints nothing, skip this step.

4. In the `@media (max-width: 860px)` blocks, change only the selectors of the four lines quoted third in Problem:
   - `.chat-floating .chat.open .log { max-height: min(60vh, 520px); …` → `.chat-floating .log { max-height: …`
   - `.chat-floating .log, .chat-floating .chat.open .chat-bar { background: #fff; …` → `.chat-floating .log, .chat-floating .chat-bar { …`
   - `.chat-floating .chat.open .log { box-shadow: …` → `.chat-floating .log { box-shadow: …`
   - `.chat-floating .chat.open .chat-bar { box-shadow: …` → `.chat-floating .chat-bar { box-shadow: …`

   Then `grep -n "chat.open .log\|chat.open .chat-bar\|chat.open { gap" src/web/admin.css` must print nothing.

5. In the `.halt { position: relative; … }` rule change `display: none;` to `display: flex;` and its second line to
   `  transition: background-color var(--fast) ease, transform var(--fast) var(--ease), opacity var(--fast) var(--ease), visibility 0s; }`.
   Change the `.send { transition: … }` line to
   `.send { transition: background-color var(--fast) ease, transform var(--fast) var(--ease), opacity var(--fast) var(--ease), visibility 0s; }`.
   (Both lists must keep this order: the next step delays the fourth item.)

6. Replace the two lines `.busy .composer .halt { display: flex; }` and `.busy .composer .send { display: none; }` with:

```css
/* The send button and the stop button stand in one place and change over by fading. The one not in use cannot be
   pressed, is hidden once it has faded (so Tab never lands on it), and its ring does not turn. */
.composer .halt { margin-left: -32px; }
.chat-floating .composer .halt { margin: 0 -4px 0 -40px; }
.shell:not(.busy) .composer .halt, .busy .composer .send { opacity: 0; visibility: hidden; pointer-events: none; transition-delay: 0s, 0s, 0s, var(--fast); }
.shell:not(.busy) .composer .halo { animation-play-state: paused; }
```

   (-32px = the button's 30px and the row's 2px gap. In the bar: -40px centres the 42px button on the 34px one
   across the 2px gap, and -4px gives back what sticks out on the right.)

7. Change `.chat-floating .halt { width: 42px; height: 42px; margin-left: 6px; }` to
   `.chat-floating .halt { width: 42px; height: 42px; }`. In the line
   `.chat-floating.busy .composer .input > :not(.tools), .chat-floating.busy .composer .tools > :not(.halt) { display: none; }`
   change `:not(.halt)` to `:not(.halt, .send)`, and add after it:
   `.chat-floating.busy .composer .tools { margin-left: 6px; }`.

8. Inside `@supports (interpolate-size: allow-keywords) { … }` of the folding block (~line 1100), after the line
   `.shell details:not(.menu)[open]::details-content { block-size: auto; }`, add:

```css
    /* In the left panel the line that says what is being done opens above the box and closes again as a fold
       does, so the box settles when the answer is done instead of jumping. (-6px takes back the box's gap.) */
    .chat-docked .status { overflow: clip; transition: height .16s var(--ease), min-height .16s var(--ease), margin-bottom .16s var(--ease), opacity .16s var(--ease), display .16s allow-discrete; }
    .chat-docked:not(.busy) .status { height: 0; min-height: 0; margin-bottom: -6px; opacity: 0; }
    @starting-style { .chat-docked.busy .status { height: 0; min-height: 0; margin-bottom: -6px; opacity: 0; } }
    .vt-chat .chat-docked .status { transition: none; }
```

   Do not change `.status { display: none; … }` or `.busy .status { display: flex; }`.

## Boundaries

- `src/web/admin.css` only. Do NOT touch `admin.js` (`openLog`, `setRunning`) or `templates/chat.html`.
- Do NOT change any `blur(…)` value (plan 010), the ring's keyframes or duration, `.status .word` (plan 009), or
  the sizes and colours of `.send` and `.halt`.
- No new dependencies. If a step does not match the code found, STOP and report instead of improvising.

## Verification

- **Mechanical** (from the repository root): the grep of step 4 prints nothing;
  `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error;
  `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`;
  `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
  (`node --check src/web/admin.js` still prints nothing; the file is not touched.)
- **Feel check**: run the built binary, open `/admin` in Chrome. Animations panel at 10% throughout.
  - Floating size, with a conversation: click into the box (the log opens), then the caret at the top right of
    the log (it closes). Opening: heading and log rise 8px and fade in together, one 180ms motion. Closing: they
    sink 8px and fade out in 120ms **keeping their padding, rounded corners, glass and shadow to the last frame**,
    and the bar below does not move by a pixel at the start or the end. Open and close quickly several times:
    it turns round from where it is, never jumps.
  - Open, closed and without the script (DevTools → Settings → Debugger → Disable JavaScript, reload with a
    conversation in floating size): the log looks as before this change (compare with a screenshot taken first).
  - Switch docked → floating and mini → floating: the log has no extra fade of its own during the morph.
  - Docked size: send a message. The send button fades into the stop ring in the same spot; the status line
    opens above the box in 160ms. When the answer is done the ring fades back into the send button in place and
    the status line closes smoothly while the log grows; nothing jumps. Toggling the class `busy` on `.shell` in
    the Elements panel repeats it at will; toggling fast never shows both buttons solid or neither.
  - Floating size while busy: the stop ring sits where the send button was, 3px from the bar's top, bottom and
    right edge, and as far from the round caret button on its left as before (12px).
  - Tab through the composer when idle: focus goes to the send button and never to an invisible stop button;
    while busy it reaches the stop button and not the send button.
  - Rendering → "Emulate CSS prefers-reduced-motion: reduce": the log only fades (120ms, no rise or sink), the
    buttons still crossfade, the status line opens and closes at once.
- **Done when**: no rule for the floating log's layout mentions `.chat.open` except the one that sets `display`
  and `transition-duration`, the commands pass, and every item of the feel check holds.

Known and accepted: in a browser without view transitions, or with reduced motion, switching docked → floating
while an answer runs shows the log fading out for 120ms above the bar; a browser that does not hold the first
paint for the script (`blocking="render"`) may show the same once on a floating page's load.
