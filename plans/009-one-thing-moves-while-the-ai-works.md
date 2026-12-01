# 009 — Let one thing move while the assistant works

- **Status**: DONE (executed 2026-12-01: 4f15753)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css` and `src/web/admin.js`; if the quoted code is not found, STOP)
- **Severity**: MEDIUM
- **Category**: Purpose + Performance + Accessibility
- **Estimated scope**: 4 files (`src/web/admin.css` ~8 lines, `src/web/admin.js` ~35 lines, most of them deleted, `src/web/templates/chat.html` 1 attribute, `src/web/chat.rs` 1 comment)

## Problem

The stylesheet's own rule for the box while a turn runs is (`src/web/admin.css:1228-1230`) "the ring is the only
thing that moves". In fact four things loop at once: the ring (`hc-turn` on `.halt .halo`, `admin.css:1235`, or
`hcspin` on `.mini-btn .ring`, `admin.css:291`), the reply's cursor (`hcpulse`, `admin.css:135`), a glint across
the status word, and the word itself changing every 2.6s.

```css
/* src/web/admin.css:1281-1288 — current */
/* ---- while a turn runs: a word for the kind of work, lit by a slow glint, changing as the work goes on; the
   step beside it; and, before the reply begins, the end of what the model is turning over, going by. ---- */
.status .word, .mini .pill .word { flex: none; font-size: 13px; font-weight: 500; color: var(--ink);
  background: linear-gradient(100deg, var(--ink) 0%, var(--ink) 38%, var(--ink-3) 50%, var(--ink) 62%, var(--ink) 100%) 0 0 / 240% 100%;
  -webkit-background-clip: text; background-clip: text; -webkit-text-fill-color: transparent; animation: hc-glint 2.2s linear infinite; }
@keyframes hc-glint { from { background-position: 120% 0; } to { background-position: -120% 0; } }
.status .word.in, .mini .pill .word.in { animation: hc-glint 2.2s linear infinite, hc-word-in .24s var(--ease); }
@keyframes hc-word-in { from { opacity: 0; transform: translateY(4px); } }
```

```css
/* src/web/admin.css:1298-1303 — current */
.steps ol > li.new { animation: hc-step-in .28s var(--ease); }
@keyframes hc-step-in { from { opacity: 0; transform: translateY(3px); } }
@media (prefers-reduced-motion: reduce) {
  .status .word, .mini .pill .word, .status .word.in, .mini .pill .word.in { animation: none; -webkit-text-fill-color: currentColor; background: none; }
  .steps ol > li.new { animation: none; }
}
```

```js
/* src/web/admin.js:644-683 — current */
// While a turn runs the box says what kind of work is under way, in words that change as it goes on: a list for
// each kind (`view.status.phase`), walked through at a reading pace. The step itself is said beside the word.
const PHASE_WORDS = {
  think: [['思考中', 'Thinking'], ['琢磨一下', 'Turning it over'], ['理一理思路', 'Sorting it out'], ['想想怎么做', 'Working out how'], ['斟酌细节', 'Weighing the details']],
  read: [['翻看内容', 'Looking through'], ['查一查', 'Looking it up'], ['核对现状', 'Checking what is there'], ['找相关的地方', 'Finding where it is']],
  write: [['搭建中', 'Building'], ['动手改', 'Making the change'], ['一处处落实', 'Putting it in place'], ['细细打磨', 'Finishing it']],
  check: [['检查一遍', 'Checking it over'], ['核对结果', 'Checking the result']],
  ask: [['等你回答', 'Waiting for you']],
  reply: [['组织语言', 'Putting it into words'], ['写回复', 'Writing the reply']],
};
let phase = '';
let phaseAt = 0;
let phaseTimer = null;

function showWord(text) {
  for (const el of $$('[data-status-word]')) {
    if (el.textContent === text) continue;
    el.textContent = text;
    // The new word comes in; the animation is restarted by taking the class off and on.
    el.classList.remove('in');
    void el.offsetWidth;
    el.classList.add('in');
  }
}

function setPhase(next, first) {
  if (next === phase) return;
  phase = next;
  phaseAt = 0;
  clearInterval(phaseTimer);
  phaseTimer = null;
  if (!next) return;
  const words = PHASE_WORDS[next] || PHASE_WORDS.think;
  showWord(first || tr(...words[0]));
  if (words.length < 2) return;
  phaseTimer = setInterval(() => {
    phaseAt = (phaseAt + 1) % words.length;
    showWord(tr(...words[phaseAt]));
  }, 2600);
}
```

```html
<!-- src/web/templates/chat.html:33-35 — current -->
<div class="status" role="status" aria-live="polite">
<span class="spin" aria-hidden="true"></span>
<span class="now"><span class="word" data-status-word>{{ chat.status.word }}</span><span class="label" data-status-label>{{ chat.status.label|t }}</span><span class="step" data-status-step>{% if chat.status.step %}{{ ("第 " ~ chat.status.step ~ " 步")|t }}{% endif %}</span></span>
```

Why it matters:

- `hc-glint` animates `background-position` under `background-clip: text` forever: the text is repainted every
  frame, inside surfaces that also carry `backdrop-filter`. It is decoration on something seen all day.
- The 2.6s cycle swaps synonyms with nothing new to say. The word sits in a `role="status" aria-live="polite"`
  region, so a screen reader reads a new synonym out every 2.6 seconds.
- `showWord` restarts a keyframe by forcing layout (`void el.offsetWidth`).
- `hc-word-in` takes .24s to move 4px and `hc-step-in` .28s to move 3px: slow for the distance.

What a real change is: `apply` calls `setPhase(view.running ? view.status.phase : '', view.status.word)`
(`admin.js:623`). The server (`src/web/chat.rs:222-234, 263`) sets `phase` to one of `think`, `read`, `write`,
`check`, `ask`, `reply` and always sends its word (`status.word`, already in the page's language, `思考中` when
unknown). So the word really changes when the phase does, and the script's own lists are only the synonyms.
What `.label` carries: the current step's own description (`s.label`), and it is empty in the `think` and
`reply` phases (`chat.rs:223, 233`).

## Target

- The ring is the one indicator that loops. (The reply's cursor stays: it marks where text is being written and
  only changes opacity.)
- The status word is plain ink text. `hc-glint`, `hc-word-in` and the `.word.in` rule are deleted, with their
  reduced-motion counterpart.
- The word changes only when `view.status.phase` changes. `PHASE_WORDS`, `phaseAt`, `phaseTimer` and the
  `setInterval` are deleted; `setPhase` shows the server's word.
- When the word changes it enters once: `opacity 0 → 1` and `translateY(4px) → none`, `160ms`, the `--ease`
  curve, run with the Web Animations API (any entrance still running on that element is cancelled first), not for
  people who asked for less motion (`calm()`): for them the word simply changes.
- `hc-step-in` lasts `.18s`.
- The word in the status row is `aria-hidden="true"`; the row then announces the step's description (`.label`)
  and its number (`.step`) as they change. Consequence to know: in the `think` and `reply` phases `.label` is
  empty, so the row announces nothing then. The word in the mini pill (`chat.html:60`) is NOT hidden: it is the
  only text that pill has, and it now changes a few times a turn instead of every 2.6s.

## Repo conventions to follow

- Tokens in `admin.css` `:root`: `--ease: cubic-bezier(.23, 1, .32, 1)`. JS motion uses the Web Animations API and
  checks `calm()`; the exemplar is in `setPending` (`admin.js:692`):
  `c.animate?.([{ opacity: 0, transform: 'translateY(4px)' }, { opacity: 1, transform: 'none' }], { duration: 200, … })`.
- `admin.js` is plain ES2020 (no `||=`). Comments are present-tense English sentences about what the person sees.

## Steps

1. `src/web/admin.js`: run `grep -n "function easeOut" src/web/admin.js`. If it prints a line (plan 010 or 019,
   which add the same helper, has been executed), use that function and add nothing. If it prints nothing, insert
   this directly after the function `calm()` (which ends
   `return !!window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;` `}`):

```js
/** The curve everything here arrives, leaves and answers with: `--ease` of admin.css, read once. */
let easeCurve;
function easeOut() {
  if (!easeCurve) easeCurve = getComputedStyle(document.documentElement).getPropertyValue('--ease').trim() || 'ease-out';
  return easeCurve;
}
```

2. `src/web/admin.js`: replace the whole block quoted above (from the comment `// While a turn runs the box says`
   through the closing `}` of `setPhase`) with:

```js
// While a turn runs the box says what kind of work is under way in one word (`view.status.phase`, and the
// server's word for it). The word changes when the kind of work does, and only then. The step itself is said
// beside the word.
let phase = '';

function showWord(text) {
  for (const el of $$('[data-status-word]')) {
    if (el.textContent === text) continue;
    el.textContent = text;
    // The new word comes in once, from just below. One that is still coming in is dropped first, so a second
    // change never starts on top of it.
    el.getAnimations?.().forEach((a) => a.cancel());
    if (!calm()) el.animate?.([{ opacity: 0, transform: 'translateY(4px)' }, { opacity: 1, transform: 'none' }], { duration: 160, easing: easeOut() });
  }
}

function setPhase(next, word) {
  if (next === phase) return;
  phase = next;
  if (next) showWord(word);
}
```

   The call in `apply` (`setPhase(view.running ? view.status.phase : '', view.status.word);`) stays as it is.
   Then run `grep -n "phaseAt\|phaseTimer\|PHASE_WORDS" src/web/admin.js`: it must print nothing.

3. `src/web/admin.css`: replace the first CSS block quoted above (the two comment lines through
   `@keyframes hc-word-in { … }`) with:

```css
/* ---- while a turn runs: a word for the kind of work, in plain ink, changing only when the work does (admin.js
   brings the new word in); the step beside it; and, before the reply begins, the end of what the model is
   turning over, going by. ---- */
.status .word, .mini .pill .word { flex: none; font-size: 13px; font-weight: 500; color: var(--ink); }
```

4. `src/web/admin.css`: replace the second CSS block quoted above with:

```css
.steps ol > li.new { animation: hc-step-in .18s var(--ease); }
@keyframes hc-step-in { from { opacity: 0; transform: translateY(3px); } }
@media (prefers-reduced-motion: reduce) { .steps ol > li.new { animation: none; } }
```

   (Plan 004 rewrites the comment above this rule; leave whichever comment is there.) Then run
   `grep -n "hc-glint\|hc-word-in\|word\.in" src/web/admin.css src/web/admin.js`: it must print nothing.

5. `src/web/templates/chat.html`, in the status row only: change `<span class="word" data-status-word>` to
   `<span class="word" data-status-word aria-hidden="true">`. Do not change the `.word` inside
   `<span class="pill" role="status" data-mini-pill>`.

6. `src/web/chat.rs`: the doc comment above `const PHASE_WORDS` reads
   `/// The first word the box shows for each kind of work; the script goes on through its own list from there.`
   Replace that one line with `/// The word the box shows for each kind of work.` (a comment only; no code).

## Boundaries

- Do NOT touch the ring (`.halt .halo`, `hc-turn`, `.mini-btn .ring`, `.spin`, `hcspin`) or the cursor (`hcpulse`).
- Do NOT touch `apply`, `setPending` or `dismiss` (plans 004, 019 and 010 own them). The only markup change is the
  one attribute in step 5; the only Rust change is the one comment in step 6. No text is added, so
  `src/i18n/en.tsv` is not touched.
- No new dependencies. If a step does not match the code found, STOP and report instead of improvising.

## Verification

- **Mechanical** (from the repository root):
  - `node --check src/web/admin.js` prints nothing.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome, send a message that makes the assistant read,
  change something and reply. Check docked, floating and mini sizes. Confirm:
  - The status word is solid ink; nothing sweeps across it. DevTools → Rendering → "Paint flashing": the word is
    not repainted continuously while the assistant thinks.
  - Watch a long "thinking" stretch for 10 seconds: the word does not change. It changes when the work does
    (thinking → looking through → building → putting it into words), and each change rises 4px and fades in once.
  - Animations panel at 10%: the word's entrance is one 160ms animation with opacity and transform in step; a
    second change during it starts cleanly from the new word, with no leftover of the old one. A new step in the
    "过程" list takes 180ms.
  - The only thing that loops in the composer is the ring around the stop button (in mini size, the ring around
    the round button).
  - Elements panel: the status row's `.word` has `aria-hidden="true"`; the mini pill's does not.
  - Rendering → "Emulate CSS prefers-reduced-motion: reduce": the word changes at once with no movement; steps
    appear at once; the ring still turns (slower, as before).
- **Done when**: both greps in steps 2 and 4 print nothing, the four commands pass, and the feel check holds.
