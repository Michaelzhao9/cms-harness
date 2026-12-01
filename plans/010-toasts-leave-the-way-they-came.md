# 010 — Toasts leave the way they came

- **Status**: DONE (executed 2026-12-01: 76f0cf6)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: MEDIUM
- **Category**: Performance + Physicality
- **Estimated scope**: 2 files (`src/web/admin.css`, `src/web/admin.js`), about 35 changed lines

## Problem

1. Glass that moves is blurred by more than 20px. Heavy blur is redrawn on every frame of the motion and is
   expensive, most of all in Safari. The rule is: under 20px on anything that animates.

```css
/* src/web/admin.css:300 — current (the toast rises in with hc-note-in and leaves through dismiss()) */
.toast { display: flex; flex-direction: column; gap: 10px; padding: 14px 16px; border-radius: 20px; font-size: 13px; line-height: 1.5; background: rgba(250, 250, 252, .9); backdrop-filter: blur(22px) saturate(1.8);
/* src/web/admin.css:829 — current (.pen-tools enters with hc-from-right; .pen-btn gives under a press) */
.pen-btn, .pen-tools { background: linear-gradient(180deg, rgba(255, 255, 255, .72), rgba(255, 255, 255, .56)); backdrop-filter: blur(22px) saturate(1.8);
/* src/web/admin.css:258 — current (both enter with a transition of opacity and translate, line ~1111) */
.chat-floating .log, .chat-floating .chat.open .chat-bar { background: linear-gradient(180deg, rgba(255, 255, 255, .78), rgba(255, 255, 255, .66)); backdrop-filter: blur(22px) saturate(1.8); }
/* src/web/admin.css:286 and :294 — current (.mini-btn gives under a press and stands beside .pen-btn, the same glass) */
  background: linear-gradient(180deg, rgba(255, 255, 255, .62), rgba(255, 255, 255, .46)); backdrop-filter: blur(22px) saturate(1.8);
  background: linear-gradient(180deg, rgba(255, 255, 255, .62), rgba(255, 255, 255, .46)); backdrop-filter: blur(22px) saturate(1.8); box-shadow: 0 0 0 1px rgba(16, 16, 24, .08), 0 12px 28px -14px rgba(16, 16, 24, .3); }
```

2. A toast comes up from below but is squashed flat where it stands when it leaves. The exit animates `height`,
   `padding` and `margin` (layout, on a blurred element, every frame), and when it is called while the toast is
   still arriving the opacity jumps to 1 first. The "published" pill (`.pubbed`, centred with
   `transform: translateX(-50%)`) leaves through the same function and is squashed too.

```js
// src/web/admin.js:72 — current
/** Takes a note off the screen the way it came, quicker, and closes the room it took so the ones above it
 * settle down instead of jumping. */
function dismiss(t) {
  if (!t.isConnected || t.dataset.leaving) return;
  if (calm() || !t.animate) return t.remove();
  t.dataset.leaving = '1';
  t.style.overflow = 'hidden';
  const s = getComputedStyle(t);
  t.animate(
    [
      { opacity: 1, height: s.height, paddingTop: s.paddingTop, paddingBottom: s.paddingBottom, marginBottom: '0px' },
      { opacity: 0, height: '0px', paddingTop: '0px', paddingBottom: '0px', marginBottom: `-${getComputedStyle(t.parentElement).rowGap || '0px'}` },
    ],
    { duration: 180, easing: 'cubic-bezier(.23, 1, .32, 1)' },
  ).finished.then(() => t.remove(), () => t.remove());
}
```

```css
/* src/web/admin.css:1319 and :1333 — current (the entrance: no transform-origin, though toasts sit bottom right) */
  .toast { animation: hc-note-in .28s var(--ease) both; }
@keyframes hc-note-in { from { opacity: 0; transform: translateY(10px) scale(.98); } }
```

Callers of `dismiss`: the toast's close button, its two action buttons, its 12-second timer (all in `toast()`), and
`setTimeout(() => dismiss(pubbed), 6000);` for the pill.

## Target

- The five `blur(22px) saturate(1.8)` quoted above become `blur(16px) saturate(1.8)`. Nothing else on those lines
  changes. The floating composer's `blur(28px) saturate(1.9)` (`.chat-floating .composer`, line ~263) stays: the
  composer does not animate by itself.
- The toast's entrance scales from the corner it sits in: `transform-origin: right bottom`.
- `dismiss(t)`: the note sinks 10px and fades to nothing in 160ms on `--ease`, starting from its opacity and place
  at that moment; then it is removed, and the notes above it slide down into the room it left (200ms,
  `--ease-move`). Only `opacity`, `translate` and `transform` are animated. Under reduced motion: a 120ms `ease`
  fade with no movement, then removal, and the others step down at once.

```css
/* src/web/admin.css — target */
  .toast { animation: hc-note-in .28s var(--ease) both; transform-origin: right bottom; }
```

```js
// src/web/admin.js — target: placed directly after calm() (ONLY if no function named easeOut exists yet, see step 3)
/** The curve everything here arrives, leaves and answers with: `--ease` of admin.css, read once. */
let easeCurve;
function easeOut() {
  if (!easeCurve) easeCurve = getComputedStyle(document.documentElement).getPropertyValue('--ease').trim() || 'ease-out';
  return easeCurve;
}

// src/web/admin.js — target: the whole of dismiss(), comment included
/** Takes a note off the screen the way it came: it sinks back down and fades, from wherever it is at that moment
 * (one that is still arriving turns round where it is), and then the notes above it slide down into the room it
 * left. Nothing is squeezed. For people who asked for less motion it only fades, and the others step down. */
function dismiss(t) {
  if (!t.isConnected || t.dataset.leaving) return;
  if (!t.animate) return t.remove();
  t.dataset.leaving = '1';
  const quiet = calm();
  // Where it is now is read before its arriving is stopped, so that stopping it moves nothing.
  const { opacity, translate, transform } = getComputedStyle(t);
  const [x = '0px', y = '0px'] = translate === 'none' ? [] : translate.split(' ');
  t.getAnimations().forEach((a) => a.cancel());
  const gone = () => {
    if (!t.isConnected) return;
    const rest = [...t.parentElement.children].filter((el) => el !== t);
    const tops = rest.map((el) => el.getBoundingClientRect().top);
    t.remove();
    if (quiet) return;
    const move = getComputedStyle(document.documentElement).getPropertyValue('--ease-move').trim() || 'ease-in-out';
    rest.forEach((el, k) => {
      const dy = tops[k] - el.getBoundingClientRect().top;
      // Added to whatever else moves it, so a note that is itself arriving or leaving is not thrown off.
      if (Math.abs(dy) > 0.5) el.animate([{ translate: `0 ${dy}px` }, { translate: '0 0' }], { duration: 200, easing: move, composite: 'add' });
    });
  };
  t.animate(
    [
      { opacity, translate, transform },
      { opacity: 0, translate: quiet ? translate : `${x} calc(${y} + 10px)`, transform },
    ],
    { duration: quiet ? 120 : 160, easing: quiet ? 'ease' : easeOut(), fill: 'forwards' },
  ).finished.then(gone, gone);
}
```

Why it is written this way (do not "simplify" these away):
- `translate` is its own property and adds to `transform`, so the pill keeps its `translateX(-50%)` and a toast
  caught mid-entrance keeps the `transform` it had (it is held the same in both keyframes).
- `fill: 'forwards'` keeps the note invisible until `gone` removes it.
- `composite: 'add'` lets two notes dismissed one after the other both move their neighbours correctly.
- The pill has no neighbours that move when it goes (it is absolutely positioned), so `dy` is 0 for each and
  nothing else animates: the same function serves it. Its entrance belongs to plan 022.

## Repo conventions to follow

- Tokens are in `src/web/admin.css` `:root`: `--ease: cubic-bezier(.23, 1, .32, 1)` (entering, leaving),
  `--ease-move: cubic-bezier(.77, 0, .175, 1)` (something on screen moving to another place). JS reads them from
  the root's computed style; it does not type the curve again.
- Reduced motion in JS is the existing helper `calm()` (`admin.js`, directly above `dismiss`). Movement is dropped,
  the fade stays.
- JS motion uses the Web Animations API (`element.animate`), as `dismiss` already does. No library.
- Motion helpers sit together near the top of `admin.js` (`animate()`, `calm()`, `dismiss()`), each with a
  `/** … */` comment in plain present-tense sentences about what the person sees. Imitate them.

## Steps

1. `src/web/admin.css`: in each of the five places quoted in Problem 1 (find them with
   `grep -n "blur(22px)" src/web/admin.css`: exactly five lines, the rules `.chat-floating .log, …`, `.mini-btn`,
   `.mini .pill`, `.toast`, `.pen-btn, .pen-tools`), change `blur(22px)` to `blur(16px)`. If grep shows more or
   fewer than five, STOP and report. Do not touch the line with `blur(28px)`.
2. `src/web/admin.css`: replace the line `  .toast { animation: hc-note-in .28s var(--ease) both; }` with the
   Target line. Leave `@keyframes hc-note-in` as it is.
3. `src/web/admin.js`: run `grep -n "function easeOut" src/web/admin.js`. If it prints a line (plan 009 or 019
   has been executed; they define the same helper), use that function and add nothing. If it prints nothing, add
   the `easeCurve`/`easeOut` block from Target directly after the `calm()` function.
4. `src/web/admin.js`: replace the whole `dismiss` function and its comment (quoted in Problem 2) with the Target
   version. Do not change its callers.

## Boundaries

- Do NOT change `toast()`, the timers (12000, 6000), the markup, or `.toasts`' position.
- Do NOT give `.pubbed` an entrance (plan 022) and do NOT touch `@keyframes hc-note-in` or the `.note` rule.
- Do NOT change the composer's `blur(28px)` or any `blur(16px)` already in the file (`.navigator, .pubbed`).
- Do NOT animate height, padding, margin or any other layout property.
- No new dependencies. If a step does not match the code you find, STOP and report instead of improvising.

## Verification

- **Mechanical**, from the repository root:
  - `node --check src/web/admin.js` prints nothing.
  - `grep -c "blur(22px)" src/web/admin.css` prints `0`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome. A toast appears whenever a save by hand fails
  (`toast(tr('没存上', 'Not saved'), …)` in `canvasStep`), so to get several at will: open the workbench on the
  draft, select an element in the preview, set DevTools → Network → "Offline", and change its style in the element
  bar three times (bold, a colour, a size). Each failure raises a toast; they stay 12 seconds. DevTools →
  Animations panel → 10% playback. Confirm:
  - A toast grows from its bottom right corner, not from its middle.
  - Pressing × makes it sink about 10px and fade; its height never changes, its text is never clipped.
  - With three toasts, dismissing the lowest: after it has gone, the two above slide down together into its room,
    easing in and out; they do not jump. Dismissing the top one moves nothing else.
  - Pressing × while a toast is still rising (at 10% speed there is time): it turns round from where it is; its
    opacity does not flash to full first.
  - Publish something so the dark "published" pill shows at the bottom of the preview; after 6 seconds it sinks
    and fades while staying centred (no sideways jump), and is not squashed.
  - DevTools → Rendering → "Emulate CSS prefers-reduced-motion: reduce": a dismissed toast and the pill fade out
    in place with no movement, and the toasts above step down at once.
- **Done when**: no `blur(22px)` is left, `dismiss` animates only `opacity`, `translate` and `transform`, and
  every check above passes.
