# 023 — The preview changes width where it stands

- **Status**: DONE (executed 2026-12-01: 6ca0622)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: LOW
- **Category**: Missed opportunities
- **Estimated scope**: 3 files (`src/web/admin.js`, `src/web/admin.css`, `src/web/templates/home.html`), about 55 added lines

## Problem

Choosing desktop, tablet or phone width for the preview follows a plain link: the whole admin loads again, the
preview goes blank and comes back at the top of its page, the selection and the chat's scroll are lost. Only one
class on the stage and a few attributes actually depend on the width.

```html
<!-- src/web/templates/home.html:29-35 — current -->
<details class="menu" data-menu>
<summary class="ib wide" aria-label="{{ '预览宽度：'|t }}{{ names[width] }}">{{ i.icon(icons[width], 17) }}{{ i.icon("caret-down", 10) }}</summary>
<div class="pop" role="menu">
{% for w in ["desktop", "tablet", "mobile"] %}<a role="menuitemradio" href="{{ links[w]|safe }}" aria-checked="{{ 'true' if width == w else 'false' }}">{{ i.icon(icons[w], 17) }}{{ names[w] }}{{ "宽度"|t }}</a>
{% endfor -%}
</div>
</details>
```

How the width is stored: nowhere but the address. `src/web/chat.rs:302-303` reads the query parameter `w`
(`let width = if matches!(w.as_str(), "tablet" | "mobile") { w } else { "desktop".into() };`); nothing is saved
on the server. The admin already keeps other view state the same way (`src/web/admin.js:1068-1070`:
`url.searchParams.set('p', path); history.replaceState(null, '', url);`).

Everything in the page that depends on the width (all of it can be set from the script; the preview's own
address does not carry the width, and the site inside answers the frame's real width by itself):

| Where | What |
| --- | --- |
| `home.html:48` | the stage's class `w-desktop` / `w-tablet` / `w-mobile` (the CSS widths, `fitFrames()`, the warning's wording) |
| `home.html:30, 32` | the menu button's `aria-label` and first icon; each item's `aria-checked` |
| `home.html:22` | `<input type="hidden" name="w">` in the address form |
| `home.html:36, 152` | the side-by-side link and the "看线上" link, whose `href` carries `w=` |
| `home.html:119` | `data-tier` on `[data-c-tier]`: the width hand edits are saved for (`width()`, `canvasTier()`) |
| the address | `w=` in `location`, which `setPage` and the sidebar fold read back |

The morph rules for the stage (`src/web/admin.css:905-912`) were written for a pane that changes size with the
same picture in it. For a width change the pane stays and the picture differs, and two of those rules are wrong
for it:

```css
/* src/web/admin.css:903, 910-911 — current */
::view-transition-old(main) { z-index: 1; animation: hc-vt-out calc(var(--vt) * .4) ease calc(var(--vt) * .6) both; }
::view-transition-old(stage) { animation: none; }
::view-transition-new(stage) { animation: hc-vt-in calc(var(--vt) * .5) ease both; }
```

With no `kind`, the old picture of the work area (toolbar with the menu still open) would sit on top for 144ms,
and the old picture of the preview would never fade: going from desktop to phone, the desktop picture would stay
beside the phone until the transition ends and then be cut. So a kind is needed: `vt-width`.

```js
// src/web/admin.js:56-65 — current
function animate(change, kind) {
  if (!document.startViewTransition || calm()) return change();
  const root = document.documentElement;
  root.classList.remove('vt-nav', 'vt-chat');
  if (kind) root.classList.add(kind);
  const t = (moving = document.startViewTransition(change));
  // One that is cut short by the next (two quick presses) ends at once: that is its promise turned down.
  t.ready.catch(() => {});
  t.finished.catch(() => {}).finally(() => { if (moving === t) root.classList.remove('vt-nav', 'vt-chat'); });
}
```

## Target

A click on a width changes the stage's class inside `animate(change, 'vt-width')`: the admin stays, the preview
keeps its page and its scroll, the toolbar shows the new width at once, and in the pane the old picture fades out
in 108ms (`--vt` × .45) while the new one fades in over 144ms starting 60ms later (`--vt` × .6 after
`--vt` × .25): the same pace and `ease` the chat's two pictures already use (`.vt-chat`, `admin.css:881-882`),
204ms in all. The selection lets go, as it did when the page loaded again. The width is written to the address
with `history.replaceState`. Without the script, with a modifier key, or if anything throws, the link is followed
as today.

```css
/* target: src/web/admin.css, right after the line that begins
   `:root:has(.stage:is(.w-tablet, .w-mobile, .v-split))::view-transition-old(stage)` */
/* The preview changing width (`vt-width`, admin.js): the pane stays and the picture in it changes. The two
   pictures do not agree, so the old one leaves quickly and the new one follows, as the chat's do; the toolbar
   above is simply as it is now. */
.vt-width::view-transition-old(main) { display: none; }
.vt-width::view-transition-old(stage) { animation: hc-vt-out calc(var(--vt) * .45) ease both; }
.vt-width::view-transition-new(stage) { animation: hc-vt-in calc(var(--vt) * .6) ease calc(var(--vt) * .25) both; }
```

Reduced motion: `animate()` runs the change at once when `calm()` is true, and `admin.css:895-896` switches every
view-transition animation off; the width then changes in one step, still without a reload.

## Repo conventions to follow

- View transitions go through `animate(change, kind)`; a kind is a class on `<html>` that `admin.css` keys rules
  on. Exemplar: `setMode` (`src/web/admin.js:89-98`) with `'vt-chat'` and its rules at `admin.css:880-882`.
- Tokens: `--vt: .24s` is the one pace of the morphs; fades inside them are fractions of it on `ease`. Use
  `calc(var(--vt) * …)`, never a bare duration.
- Enhancing a control that works without the script: intercept, do it in place, fall back to the plain behaviour
  on failure. Exemplar: the sidebar fold (`src/web/admin.js:100-130`, `catch { f.submit(); }`).
- Comments are plain English sentences in the present tense that say what the thing does for the person and why.
- No user-visible text is added: the menu button's new label is rendered by the template into a `data-label`
  from strings that already exist.

## Steps

1. `src/web/templates/home.html`: in the `{% for w in ["desktop", "tablet", "mobile"] %}` line quoted above, change
   `<a role="menuitemradio" href="{{ links[w]|safe }}" aria-checked=` to
   `<a role="menuitemradio" href="{{ links[w]|safe }}" data-w="{{ w }}" data-label="{{ '预览宽度：'|t }}{{ names[w] }}" aria-checked=`.
   Nothing else in the template changes.
2. `src/web/admin.js`, `animate()`: every `root.classList.remove('vt-nav', 'vt-chat')` (two today) becomes
   `root.classList.remove('vt-nav', 'vt-chat', 'vt-width')`. In the doc comment above `animate`, change
   ``(`vt-chat`: the chat is changing size)`` to
   ``(`vt-chat`: the chat is changing size; `vt-width`: the preview is changing width)``. Change nothing else in
   the function (another plan may have added a `return` to its last statement: leave that).
3. Same file: directly after the block

```js
if (stage) {
  fitFrames();
  new ResizeObserver(fitFrames).observe(stage);
}
```

   insert

```js
// The preview's width. Desktop, tablet and phone are links that load the whole admin again, and still do without
// this script. Here the stage changes width where it stands: the preview keeps its page and its place, and the
// two pictures change places in one short motion (admin.css, `vt-width`). The width lives in the address (`w`),
// where the links put it, and everything else that carries it on is told.
const WIDTHS = ['desktop', 'tablet', 'mobile'];
function setWidth(a, w) {
  stage.classList.remove(...WIDTHS.map((x) => `w-${x}`));
  stage.classList.add(`w-${w}`);
  fitFrames();
  // The menu says the new width: its button's picture and name, and the item that is checked.
  const menu = a.closest('details');
  for (const item of $$('a[data-w]', menu)) item.setAttribute('aria-checked', String(item === a));
  const summary = $('summary', menu);
  summary.setAttribute('aria-label', a.dataset.label);
  $('svg', summary).replaceWith($('svg', a).cloneNode(true));
  menu.removeAttribute('open');
  const url = new URL(location.href);
  url.searchParams.set('w', w);
  history.replaceState(null, '', url);
  const field = $('[data-address] input[name="w"]');
  if (field) field.value = w;
  // The view's other links (side by side, the live site) keep the width they are followed at.
  for (const link of $$('.main a[href]:not([data-w])')) {
    const u = new URL(link.href);
    if (u.origin !== location.origin || u.pathname !== '/admin' || !u.searchParams.has('w')) continue;
    u.searchParams.set('w', w);
    link.href = u.pathname + u.search;
  }
  // Hand edits are saved for the width being looked at, and for all widths again until said otherwise.
  const tier = cbar?.querySelector('[data-c-tier]');
  if (tier) tier.dataset.tier = w;
  tierOnly = false;
}
document.addEventListener('click', (e) => {
  const a = e.target.closest?.('a[data-w]');
  const w = a?.dataset.w;
  if (!a || !stage || !WIDTHS.includes(w) || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
  e.preventDefault();
  if (stage.classList.contains(`w-${w}`)) return a.closest('details')?.removeAttribute('open');
  // What is selected was measured at the old width: it lets go, as it did when the page loaded again.
  post({ type: 'hc:deselect' });
  closeBar();
  animate(() => {
    try {
      setWidth(a, w);
    } catch {
      location.href = a.href;
    }
  }, 'vt-width');
});
```

4. `src/web/admin.css`: add the three `.vt-width` rules and their comment from Target right after the line that
   begins `:root:has(.stage:is(.w-tablet, .w-mobile, .v-split))::view-transition-old(stage)` (if another plan
   has put a block there already, after that block).

## Boundaries

- Do NOT change `src/web/chat.rs` or how `w` is read; do NOT save the width on the server.
- Do NOT touch the other `::view-transition-*` rules, `setMode`, the sidebar fold, `fitFrames()` itself, or the
  preview's scripts. Markup changes only as step 1 says (two `data-` attributes).
- Undo steps and the pen's tool are left as they are (an undo step carries its own width); do not clear them.
- Do NOT add dependencies. If a step does not match the code you find, STOP and report instead of improvising.

## Verification

- **Mechanical**, from the repository root:
  - `node --check src/web/admin.js` prints nothing.
  - `grep -c "'vt-nav', 'vt-chat', 'vt-width'" src/web/admin.js` prints `2`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` in Chrome, scroll the preview down a little.
  - Open the width menu, choose phone: the admin does not reload (the Network panel shows no document request),
    the preview is the same page at the same scroll, 390px wide in the middle; the menu is closed at once and
    its button shows the phone icon; the address ends up with `w=mobile`.
  - In DevTools set `:root { --vt: 2.4s; }` and switch desktop → phone → tablet → desktop: the old picture fades
    out first and the new one follows; nothing slides, stretches or squeezes; no part of the old picture is left
    standing and then cut at the end; the toolbar never shows the menu open over the new state.
  - Choose a width twice quickly: the second choice wins and nothing is left half faded.
  - Desktop width in a narrow window: the preview is scaled down to fit as before (so `fitFrames()` ran).
  - After choosing tablet: reload the browser tab (still tablet); press the side-by-side button (both panes at
    tablet width); submit the address bar with Enter (still tablet).
  - After choosing phone: click an element, the bar's width button says 所有宽度; press it: it says 只改手机
    (Phone only). Move the element and reload the tab: the move is there at phone width and not at desktop.
  - Select an element, then change width: the bar and the selection box are gone, no bar is left floating.
  - Cmd/Ctrl-click a width: it opens in a new tab as a plain link. With JavaScript disabled the links work as
    before.
  - Rendering → "Emulate CSS prefers-reduced-motion: reduce": the width changes in one step with no fade, still
    without a reload.
- **Done when**: a width is chosen without a document request, every item in the Problem's table shows the new
  width, the two pictures change places in about 200ms, and the link still works on its own.
