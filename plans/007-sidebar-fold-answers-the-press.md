# 007 — The sidebar's fold answers the press at once

- **Status**: DONE (executed 2026-12-01: cff9183)
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; find code by the quoted text, and if it is not found, STOP)
- **Severity**: MEDIUM
- **Category**: Interruptibility
- **Estimated scope**: 2 files (`src/web/admin.js`, `src/web/admin.css`), about 25 changed lines

## Problem

Folding the sidebar narrow (or opening it) does not reload the page: the choice is saved, the page is fetched
again for the sidebar's markup at the other width, and the two sidebars change places in a 240ms morph. Between
the press and the first moving frame there are two network round trips, one after the other, and nothing on the
screen says the press was heard. A second press in that time is dropped silently. The lock that drops it is
released as soon as the morph is started, not when it ends, so a press during the morph starts a second fetch.
On a slow connection nothing happens for seconds.

```js
// src/web/admin.js:104 — current
document.addEventListener('submit', async (e) => {
  const f = e.target;
  const to = f.elements?.nav?.value;
  if (!shell || f.getAttribute('action') !== '/admin/prefs' || !['collapsed', 'open'].includes(to)) return;
  e.preventDefault();
  if (shell.dataset.folding) return;
  shell.dataset.folding = '1';
  const forms = 'form[action="/admin/prefs"]:has(input[name="nav"])';
  try {
    await send('/admin/prefs', form({ nav: to }));
    const res = await fetch(location.href, { credentials: 'same-origin', headers: { accept: 'text/html' } });
    const next = new DOMParser().parseFromString(await res.text(), 'text/html');
    const nav = next.querySelector('.nav');
    if (!res.ok || !nav) throw new Error('no sidebar in the answer');
    animate(() => {
      $('.nav').innerHTML = nav.innerHTML;
      shell.classList.toggle('collapsed', to === 'collapsed');
      // The buttons outside the sidebar say and ask for the other thing now.
      const theirs = [...next.querySelectorAll(forms)];
      $$(forms).forEach((mine, k) => { if (theirs[k] && !mine.closest('.nav')) mine.innerHTML = theirs[k].innerHTML; });
    }, 'vt-nav');
  } catch {
    f.submit();
  } finally {
    delete shell.dataset.folding;
  }
});
```

```js
// src/web/admin.js:55 — current (the end of animate())
  const t = (moving = document.startViewTransition(change));
  // One that is cut short by the next (two quick presses) ends at once: that is its promise turned down.
  t.ready.catch(() => {});
  t.finished.catch(() => {}).finally(() => { if (moving === t) root.classList.remove('vt-nav', 'vt-chat'); });
}
```

Facts about the server the fix relies on (`src/web/admin.rs`, the `prefs` handler): a `POST /admin/prefs` that
carries the header `x-hc-fetch: 1` answers 204; without that header it answers with a redirect back to the page
named by the request's `Referer` (function `back_to`), which is the page the person is on. The site sends
`Referrer-Policy: strict-origin-when-cross-origin` (`src/web/mod.rs`), so a same-origin `fetch` carries the full
page address as its referrer.

## Target

1. One request instead of two: the POST is sent without `x-hc-fetch`, `fetch` follows the redirect, and the answer
   is this page drawn with the new choice.
2. The button answers at once and stays pressed until the sidebar has finished moving.
3. The lock covers the fetch AND the morph (`animate()` returns a promise that settles when the motion is over).
4. A server that does not answer within 4 seconds is given up on, and the form posts the old way.

A press while one fold is under way stays ignored: a view transition cannot be turned around half-way, and the
pressed button now shows why nothing more happens. This is a deliberate limit; say so in the comment.

```js
// src/web/admin.js — target: the end of animate() (it now hands back when the motion is over)
  const t = (moving = document.startViewTransition(change));
  // One that is cut short by the next (two quick presses) ends at once: that is its promise turned down.
  t.ready.catch(() => {});
  return t.finished.catch(() => {}).finally(() => { if (moving === t) root.classList.remove('vt-nav', 'vt-chat'); });
}
```

(The early `return change();` at the top of `animate()` stays as it is; callers that do not await are unaffected.)

```js
// src/web/admin.js — target: the whole listener
document.addEventListener('submit', async (e) => {
  const f = e.target;
  const to = f.elements?.nav?.value;
  if (!shell || f.getAttribute('action') !== '/admin/prefs' || !['collapsed', 'open'].includes(to)) return;
  e.preventDefault();
  // One fold at a time: its motion cannot be turned around half-way, so a press while it is under way waits for
  // nothing and does nothing. The button stays pressed for as long (admin.css), which says why.
  if (shell.dataset.folding) return;
  shell.dataset.folding = to;
  const forms = 'form[action="/admin/prefs"]:has(input[name="nav"])';
  // A server that does not answer is not waited for: the form goes the old way.
  const patience = new AbortController();
  const late = setTimeout(() => patience.abort(), 4000);
  try {
    // One request: the choice is saved, and the answer is this page again as the server draws it now (a post
    // from a form is sent back to the page it came from).
    const res = await fetch('/admin/prefs', { method: 'POST', body: form({ nav: to }), credentials: 'same-origin', signal: patience.signal });
    const next = new DOMParser().parseFromString(await res.text(), 'text/html');
    const nav = next.querySelector('.nav');
    if (!res.ok || !nav || new URL(res.url).pathname !== location.pathname) throw new Error('not this page with its sidebar');
    await animate(() => {
      $('.nav').innerHTML = nav.innerHTML;
      shell.classList.toggle('collapsed', to === 'collapsed');
      // The buttons outside the sidebar say and ask for the other thing now.
      const theirs = [...next.querySelectorAll(forms)];
      $$(forms).forEach((mine, k) => { if (theirs[k] && !mine.closest('.nav')) mine.innerHTML = theirs[k].innerHTML; });
    }, 'vt-nav');
  } catch {
    f.submit();
  } finally {
    clearTimeout(late);
    delete shell.dataset.folding;
  }
});
```

```css
/* src/web/admin.css — target: added directly after the line `.ib:hover { background: rgba(0, 0, 0, .05); }` */
/* The sidebar's button stays pressed from the press until the sidebar has moved, however long the server takes. */
.shell[data-folding] form[action="/admin/prefs"]:has(input[name="nav"]) .ib { background: rgba(0, 0, 0, .08); }
```

## Repo conventions to follow

- `form(fields)` in `admin.js` builds the POST body with the CSRF token; `send(url, body)` is the 204-style post
  (it adds `x-hc-fetch`), which is exactly what this plan stops using here, on purpose. Do not change `send`.
- States that last a moment are a `data-…` attribute on `.shell` (`data-folding` already exists) and CSS hangs on
  it. Colours for pressed/hover states are black at a low alpha (exemplar: `.ib:hover` quoted above, and
  `.set > summary:active { background: rgba(0, 0, 0, .045); }`).
- Comments: plain sentences about what the person sees and why (see the ones quoted).

## Steps

1. In `src/web/admin.js`, change the last statement of `animate()` so that it returns the promise (Target, first
   block). Only the word `return` is added.
2. Replace the whole `submit` listener quoted in Problem with the Target version. Keep the comment block above it;
   change its second sentence so it reads: "the choice is saved and, in the same request, the page comes back as
   the server draws it at the other width; the sidebar's markup is taken from it, and the two change places in one
   motion (admin.css, `vt-nav`)".
3. In `src/web/admin.css`, add the rule from Target after `.ib:hover`.
4. Check the three places the button lives so the selector reaches each: `src/web/templates/nav.html` (the form
   `class="navtoggle"`), `src/web/templates/chat.html` (lines 6-10) and `src/web/templates/home.html` (lines 8-12).
   Each is `<form … action="/admin/prefs">` with `<input type="hidden" name="nav" …>` and a `<button class="ib …">`.
   If one differs, STOP and report.

## Boundaries

- Do NOT change the server (`src/web/admin.rs`), the templates, `send()`, `form()`, or the view-transition CSS
  (plan 008 owns the morph itself).
- Do NOT add a spinner or any new element: the pressed button is the whole feedback.
- Do NOT make a second press reverse the fold; the limit is deliberate.
- No new dependencies. If the code does not match, STOP and report.

## Verification

- **Mechanical**: from the repository root:
  - `node --check src/web/admin.js` prints nothing.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked` finishes without error.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked -- --test-threads=4`: every target ends `test result: ok`.
  - `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --locked --all-targets -- -D warnings`: no warnings.
- **Feel check**: run the built binary, open `/admin` (the workbench) in Chrome with DevTools → Network open.
  - Press the sidebar button: exactly ONE `POST /admin/prefs` (followed by its redirect), no separate `GET` of the
    page by the script, no full page load (the preview iframe does not blank), and the sidebar folds.
  - Network → throttle to "Slow 3G", press again: the button is visibly pressed (darker) from the instant of the
    press until the sidebar has stopped moving; pressing it again meanwhile does nothing; when it is done the
    button is back to normal.
  - Set `:root { --vt: 2.4s; }` and press, then press again during the slow morph: no second request starts.
  - Network → "Offline", press: within 4 seconds the browser falls back to posting the form (an offline error page
    is the expected outcome here; the point is that it does not hang).
  - Do the same on an inner page (`/admin/settings`) and on a record page: after the fold the sidebar still marks
    the current page, and `location.pathname` is unchanged.
  - With `prefers-reduced-motion: reduce` emulated: the sidebar changes at once, the button's pressed look appears
    and goes.
- **Done when**: one request per fold, the pressed state spans press-to-settled, and all checks above pass.
