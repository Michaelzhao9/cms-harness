# 014 — Keep the operations page still when all is well

- **Status**: DONE (executed 2026-12-01: 11f51cf)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in
  `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, not the line number; if the
  quoted code is not found, STOP)
- **Severity**: MEDIUM
- **Category**: Purpose + Performance + Accessibility
- **Estimated scope**: 3 files (`src/web/ops.css`, `src/web/ops.js`, `src/web/templates/ops.html`), about 30 lines

## Problem

The operations page (`/admin/ops`) is read for minutes at a time and redraws every 3 seconds.

**1. The healthy lamp pulses, by repainting, and restarts out of step.** One lamp per row plus one in the strip:

```css
/* src/web/ops.css:20-25 — current */
.led { flex-shrink: 0; width: 8px; height: 8px; border-radius: 999px; background: #8e8e93; }
.led.ok { background: #30d158; box-shadow: 0 0 0 3px rgba(48, 209, 88, .22); animation: ops-lamp 2.4s ease-in-out infinite; }
.led.uneasy { background: #ffd60a; box-shadow: 0 0 0 3px rgba(255, 214, 10, .22); }
.led.down { background: #ff453a; box-shadow: 0 0 0 3px rgba(255, 69, 58, .26); }
.led.idle { background: transparent; box-shadow: inset 0 0 0 1.5px #8e8e93; }
@keyframes ops-lamp { 50% { box-shadow: 0 0 0 6px rgba(48, 209, 88, 0); } }
```

Motion on the state that needs no attention, none on the two that do; `box-shadow` animated means a repaint every
frame. And the rows are rebuilt (new lamp elements, animation from zero) whenever any number in them changed, which
is nearly every poll because the page's own poll counts as a request to the back office:

```js
// src/web/ops.js:165-182 — current (the key passed to list() holds the numbers)
    // Each surface, then the back office and the API.
    list('ends', d.ends.map((e) => [e.name, e.state, e.minute, e.n, e.title, e.url, e.people]), () => d.ends.map((e) => {
      const sys = e.name === 'admin' || e.name === 'api';
      const title = e.name === 'admin' ? tr('后台', 'Back office') : e.name === 'api' ? tr('接口', 'API') : e.name === '' ? (e.title || tr('网站', 'Site')) : (e.title || e.name);
      const where = e.name === 'admin' ? '/admin' : e.name === 'api' ? '/api · /mcp' : (e.url || `/${e.name}/`);
      const mini = shape('svg', { class: 'omini', viewBox: '0 0 120 32', preserveAspectRatio: 'none', 'aria-hidden': 'true' });
      trace(mini, e.n, 120, 32);
      const lamp = el('span', `led ${e.state}`);
      lamp.title = { ok: tr('正常', 'Normal'), uneasy: tr('有请求出错', 'Some requests failed'), down: tr('多数请求在出错', 'Most requests are failing'), idle: tr('10 分钟内没有请求', 'No requests in 10 minutes') }[e.state];
      return el('tr', sys ? 'sys' : '', null, [
        el('td', '', null, [el('div', 'owho', null, [lamp, el('span', '', null, [el('b', '', title), el('small', '', where)])])]),
        el('td', 'onum', num(e.minute.n)),
        el('td', `onum${e.minute.failed ? ' bad' : ''}`, num(e.minute.failed)),
        el('td', 'onum', e.minute.n ? String(e.minute.ms) : '–'),
        el('td', '', null, [mini]),
        el('td', 'onum', sys ? '–' : num(e.people)),
      ]);
    }));
```

**2. The meters animate `width` (layout), and one of the two transitions can never run.**

```css
/* src/web/ops.css:93-94 and :104 — current */
.meter { flex: 0 0 72px; height: 6px; border-radius: 999px; background: rgba(0, 0, 0, .08); overflow: hidden; }
.meter i { display: block; width: 0; height: 100%; border-radius: 999px; background: var(--ink); transition: width .3s var(--ease); }
.bars .obar i { display: block; height: 100%; border-radius: 999px; background: var(--ink); transition: width .3s var(--ease); }
```

```js
// src/web/ops.js:91 — current, inside meter(): a persistent element, so the width transition runs
    bar.style.width = `${(share * 100).toFixed(1)}%`;
// src/web/ops.js:207-208 — current: a new <i> every render, so `.bars .obar i`'s transition is dead
      const fill = el('i');
      fill.style.width = `${Math.max((n / stops[0][1]) * 100, 2).toFixed(1)}%`;
```

**3. A screen reader is told the uptime every 3 seconds.** The whole strip is a live region and `ops.js:142`
(`$('[data-uptime]').textContent = span(d.uptime);`) rewrites inside it on every poll:

```html
<!-- src/web/templates/ops.html:10 — current -->
<p class="ops-bar" role="status"><span class="led" data-led></span><b data-state>{{ "正在读取"|t }}</b><span class="osep"></span><span>{{ "已运行"|t }} <b data-uptime>–</b></span><span class="osep"></span><span data-build>–</span><span class="ogrow"></span><span class="beat" data-beat>{{ "每 3 秒更新"|t }}</span></p>
```

```css
/* src/web/ops.css:143 — current */
@media (prefers-reduced-motion: reduce) { .led.ok { animation: none; } .meter i, .bars .obar i { transition: none; } }
```

## Target

A healthy lamp is still. An `uneasy` or `down` lamp breathes: its ring (the same 3px ring it has today, now drawn by
`::after` as a disc of the lamp's own colour, which is invisible over the lamp itself) swells to the old 6px and
fades, by `transform` and `opacity` only, 2.4s `ease-in-out`, infinite. Under reduced motion nothing pulses and every
lamp looks exactly as it does now. Rows keep their elements between polls. Meters fill by `transform: scaleX()` over
240ms `var(--ease)`. Only the state is a live region.

```css
/* target — replaces ops.css:20-25 */
/* A lamp is still while all is well. One that is uneasy or down breathes: the ring around it swells and fades, so
   what moves on this page is what needs looking at. */
.led { position: relative; flex-shrink: 0; width: 8px; height: 8px; border-radius: 999px; background: #8e8e93; }
.led.ok { background: #30d158; box-shadow: 0 0 0 3px rgba(48, 209, 88, .22); }
.led.uneasy { background: #ffd60a; }
.led.down { background: #ff453a; }
.led.idle { background: transparent; box-shadow: inset 0 0 0 1.5px #8e8e93; }
.led:is(.uneasy, .down)::after { content: ''; position: absolute; inset: -3px; border-radius: 999px; background: rgba(255, 214, 10, .22); }
.led.down::after { background: rgba(255, 69, 58, .26); }
@media (prefers-reduced-motion: no-preference) { .led:is(.uneasy, .down)::after { animation: ops-lamp 2.4s ease-in-out infinite; } }
@keyframes ops-lamp { 50% { transform: scale(1.43); opacity: 0; } }
```

(`inset: -3px` makes the disc 14px, the lamp plus its 3px ring; `scale(1.43)` makes it 20px, the old 6px ring.)

```css
/* target — replaces the two fill rules (the `.meter` rule itself is unchanged: it already clips with its radius) */
/* The fill is a square bar scaled from the left; the track's round ends clip it. */
.meter i { display: block; width: 100%; height: 100%; background: var(--ink); transform: scaleX(0); transform-origin: left; transition: transform .24s var(--ease); }
.bars .obar i { display: block; height: 100%; border-radius: 999px; background: var(--ink); }

/* target — replaces ops.css:143 */
@media (prefers-reduced-motion: reduce) { .meter i { transition: none; } }

/* target — new rule, directly after the `.ops-bar .beat` rule */
.ops-now { display: flex; align-items: center; gap: 12px; }
```

```html
<!-- target — ops.html:10 -->
<p class="ops-bar"><span class="ops-now" role="status"><span class="led" data-led></span><b data-state>{{ "正在读取"|t }}</b></span><span class="osep"></span><span>{{ "已运行"|t }} <b data-uptime>–</b></span><span class="osep"></span><span data-build>–</span><span class="ogrow"></span><span class="beat" data-beat>{{ "每 3 秒更新"|t }}</span></p>
```

## Repo conventions to follow

- `ops.css` is loaded on an admin page, so the admin's tokens resolve: use `var(--ease)` (`cubic-bezier(.23, 1, .32, 1)`,
  defined in `src/web/admin.css` `:root`). Do not add tokens here.
- Motion that moves goes inside `@media (prefers-reduced-motion: no-preference)`.
- Rows that must survive a poll are keyed on what does not change, then filled in place. Exemplar, `ops.js:212-222`:
  `list('out', sh.out.map((o) => [o.client, o.times, listed(o.client)]), …)` followed by a loop that writes
  `.left` into the rows that are there ("Seconds to go count down between readings without the list being built again").
- Comments are plain present-tense sentences about what the thing does for the person watching. No TODOs.

## Steps

1. `src/web/ops.css`: replace the six lines quoted under Problem 1 (`.led {` … `@keyframes ops-lamp`) with the first
   target block.
2. `src/web/ops.css`: replace the `.meter i` rule and the `.bars .obar i` rule with the two target rules (and the one
   comment); replace the reduced-motion line with its target; add `.ops-now` after the `.ops-bar .beat` rule.
3. `src/web/ops.js`, in `meter()`: replace `bar.style.width = \`${(share * 100).toFixed(1)}%\`;` with
   `bar.style.transform = \`scaleX(${share.toFixed(3)})\`;`. Change the comment above the function from
   `/** Fills a meter and marks it when nearly full. */` only if it no longer reads true (it still does).
4. `src/web/ops.js`: replace the whole block quoted under Problem 1 (from the comment `// Each surface, then the back
   office and the API.` to its closing `}));`) with:

   ```js
       // Each surface, then the back office and the API. The rows are built again only when the surfaces or a lamp
       // changed; between those, their numbers are written into the rows that are there, so a lamp that breathes is
       // not started over every three seconds.
       list('ends', d.ends.map((e) => [e.name, e.state, e.title, e.url]), () => d.ends.map((e) => {
         const sys = e.name === 'admin' || e.name === 'api';
         const title = e.name === 'admin' ? tr('后台', 'Back office') : e.name === 'api' ? tr('接口', 'API') : e.name === '' ? (e.title || tr('网站', 'Site')) : (e.title || e.name);
         const where = e.name === 'admin' ? '/admin' : e.name === 'api' ? '/api · /mcp' : (e.url || `/${e.name}/`);
         const lamp = el('span', `led ${e.state}`);
         lamp.title = { ok: tr('正常', 'Normal'), uneasy: tr('有请求出错', 'Some requests failed'), down: tr('多数请求在出错', 'Most requests are failing'), idle: tr('10 分钟内没有请求', 'No requests in 10 minutes') }[e.state];
         return el('tr', sys ? 'sys' : '', null, [
           el('td', '', null, [el('div', 'owho', null, [lamp, el('span', '', null, [el('b', '', title), el('small', '', where)])])]),
           el('td', 'onum'),
           el('td', 'onum'),
           el('td', 'onum'),
           el('td', '', null, [shape('svg', { class: 'omini', viewBox: '0 0 120 32', preserveAspectRatio: 'none', 'aria-hidden': 'true' })]),
           el('td', 'onum'),
         ]);
       }));
       d.ends.forEach((e, i) => {
         const cells = $('[data-ends]').children[i]?.children;
         if (!cells || cells.length < 6) return;
         const put = (cell, text) => { if (cell.textContent !== text) cell.textContent = text; };
         put(cells[1], num(e.minute.n));
         put(cells[2], num(e.minute.failed));
         cells[2].classList.toggle('bad', !!e.minute.failed);
         put(cells[3], e.minute.n ? String(e.minute.ms) : '–');
         trace(cells[4].firstElementChild, e.n, 120, 32);
         put(cells[5], e.name === 'admin' || e.name === 'api' ? '–' : num(e.people));
       });
   ```

   Do not change `list()` itself, nor the `stops` block at `ops.js:205-210` (its bars keep their JS-set `width`).
5. `src/web/templates/ops.html`: replace line 10 with the target line. This is the one markup change of this plan.

## Boundaries

- Markup: only `ops.html` line 10, exactly as given (a wrapper `span.ops-now` carrying `role="status"`). No other
  template, no text changes, nothing in `src/i18n/en.tsv`.
- Do NOT touch `src/web/admin.css`, `admin.js`, `preview.*`, or any other plan's area.
- Do NOT change what `list()` does for the other lists, the 3-second poll, or `draw()` outside the quoted blocks.
- No new dependencies. If a quoted block is not found as quoted, STOP and report instead of improvising.
- Tests: `grep -rn "ops-bar\|data-uptime\|data-led\|data-state" tests` finds nothing about this page (`tests/hardening.rs:143` asserts only `data-ops`, `/admin/static/ops.js?v=` and `href="/admin/ops"`;
  `tests/i18n.rs:58` only fetches the page). No test line needs to change; if one fails, STOP and report it.

## Verification

- **Mechanical** (from the repository root):
  - `node --check src/web/ops.js` prints nothing.
  - `grep -n "ops-lamp\|transition: width" src/web/ops.css` shows exactly two lines, both `ops-lamp` (the
    `no-preference` rule and the keyframes), and no `transition: width`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, sign in, open `/admin/ops` in Chrome and wait for the first reading.
  - With everything healthy, nothing on the page moves except numbers and charts. Green lamps are still.
  - In the Console run `const r = document.querySelector('[data-ends] tr'); setTimeout(() => console.log(r.isConnected), 10000)`:
    it prints `true` (the row was not rebuilt by three polls).
  - Freeze the polling (`window.fetch = () => new Promise(() => {})` in the Console), then in Elements change the
    strip's lamp class to `led uneasy` and one row's lamp to `led down`. Each breathes: the ring swells from the old
    3px to about 6px while fading, then returns; the lamp itself does not change size or colour. Animations panel at
    10%: the ring's edge never jumps, and at rest it looks exactly like the old static ring.
  - Rendering → "Paint flashing": a breathing lamp does not flash green every frame.
  - Reload. The three meters (读连接, 内存, 磁盘) fill from the left once on the first reading; their track ends stay
    round; a nearly full one is red.
  - Rendering → "Emulate CSS prefers-reduced-motion: reduce": with the same forced classes no lamp pulses (the ring
    is there, still), and after a reload the meters are at their value at once.
  - Elements → Accessibility pane on `.ops-now`: role `status`, and it contains only the state text; the uptime is
    outside it. With VoiceOver on, the uptime is not spoken every 3 seconds; forcing a state change is spoken once.
- **Done when**: all mechanical commands pass, the row check prints `true`, healthy lamps are still, unhealthy ones
  breathe by transform and opacity only, and the uptime is outside the live region.
