# 024 — Measure the three costs the code cannot show

- **Status**: TODO
- **Commit**: e27fe57 (written against the working tree on top of e27fe57, which has uncommitted motion changes in
  `src/web/admin.css`, `admin.js`, `ops.css`, `preview.js`; if the quoted code is not found, STOP)
- **Severity**: MEDIUM
- **Category**: Performance (a measuring plan: it changes NO source)
- **Estimated scope**: 0 source files; one new file, `plans/024-results.md`

## Problem

Three things may or may not drop frames, and reading the code cannot settle it. Each needs a number before anyone
writes a fix.

**1. The morphs snapshot five named parts, one holding a live `<iframe>`, one made of glass.** The sidebar's fold and
the chat's size change run a same-document view transition:

```css
/* src/web/admin.css:865-871 — current */
:root { --vt: .24s; }
.nav { view-transition-name: nav; }
.chat { view-transition-name: chat; }
.main { view-transition-name: main; }
.pen { view-transition-name: pen; }
.frames { view-transition-name: stage; }
::view-transition-group(*) { animation-duration: var(--vt); animation-timing-function: var(--ease-drawer); }
```

`.frames` holds the site preview (`<iframe class="preview">`); `.chat` in its floating size and `.pen` are
`backdrop-filter` glass. The browser must rasterise every named part before the first frame can move.

**2. Fixed glass sits over a scrolling iframe.** Each of these blurs whatever is behind it, and behind it is the
preview, which scrolls:

```css
/* src/web/admin.css — current */
.chat-floating .composer { … backdrop-filter: blur(28px) saturate(1.9); … }                          /* :262-263 */
.chat-floating .log, .chat-floating .chat.open .chat-bar { … backdrop-filter: blur(22px) saturate(1.8); }  /* :258 */
.mini-btn { … backdrop-filter: blur(22px) saturate(1.8); … }                                           /* :285-286 */
.mini .pill { … backdrop-filter: blur(22px) saturate(1.8); … }                                          /* :293-294 */
.pen-btn, .pen-tools { … backdrop-filter: blur(22px) saturate(1.8); … }                                 /* :829 */
.toast { … backdrop-filter: blur(22px) saturate(1.8); … }                                               /* :300 */
.navigator, .pubbed { … backdrop-filter: blur(16px) saturate(1.6); … }                                  /* :359-360 */
```

**3. Two rings turn for as long as a turn runs**, each a gradient cut by a mask:

```css
/* src/web/admin.css:290-291 and :1235 — current */
.mini-btn .ring { display: none; position: absolute; inset: -3px; border-radius: 999px; background: conic-gradient(from 0deg, transparent 0deg, var(--mark) 300deg, transparent 360deg);
  mask: radial-gradient(farthest-side, transparent calc(100% - 3px), #000 calc(100% - 2.5px)); animation: hcspin 1.1s linear infinite; }
.halt .halo { position: absolute; inset: 0; border-radius: 999px; border: 2px solid transparent; border-top-color: var(--ink); border-right-color: var(--ink); animation: hc-turn .8s linear infinite; }
```

A rotation is cheap only if the ring is its own compositor layer and is not painted again each frame.

## Target

A filled table in `plans/024-results.md`, and for each row a verdict: "fine" or "follow-up plan needed" by the
thresholds below. No source file is changed by this plan, whatever the numbers say.

| Measurement | Becomes a follow-up plan when | Candidate fix to name in that plan (do not apply) |
| --- | --- | --- |
| 1. Morphs | any frame over 50ms during the 240ms, or a start delay over 100ms | drop `stage` as a named part; shorten the list of named parts while the chat changes size |
| 2. Glass over scroll | sustained frames over 16.7ms with no CPU throttling | lower the blur radius while the preview scrolls, or 16px everywhere |
| 3. Rings | the ring repaints every frame | `will-change: transform` on the ring only |

## Repo conventions to follow

- The web files are compiled into the binary: measure a fresh build of the current tree
  (`CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked`), run it, and open the admin at its own origin.
- Temporary changes are made in DevTools only (a class added in Elements, a throttling setting) and are gone on
  reload. Nothing is saved to `src/`.
- The morphs are run by `animate(change, kind)` in `src/web/admin.js:56`; the fold first does two network requests
  (`admin.js:113-114`: a POST to `/admin/prefs`, then a GET of the page) and only then starts the transition. That
  wait is the server's, not the animation's, and is not counted.

## Steps

Setup, once: Chrome (note its version), window at least 1440 wide so the admin is in its desktop layout, the
workbench `/admin` open on a site page long enough to scroll, signed in. Note the machine and whether it is on
battery. Close other tabs. Run `git diff --stat -- src | tail -1` and write the line down.

1. **Morphs.** DevTools → Performance → gear: tick "Screenshots"; CPU: "No throttling". For each of the six moves
   below: press Record, do the move once, wait one second, stop. Then repeat all six with CPU "4x slowdown".
   - a. fold the sidebar (the button labelled 收起导航); b. open it again (展开导航)
   - c. chat docked → floating (缩小到底部); d. floating → mini (收成小按钮); e. mini → floating (the round button);
     f. floating → docked (展开成左侧聊天栏)

   In each recording, in the Frames track find the frames between the first screenshot that differs from the still
   page and the last that does (about 240ms). Write down: (i) the longest frame in that span, in ms; (ii) how many
   frames in it exceed 32ms; (iii) the start delay: for c-f, from the `click` event in the Main track to the start
   of the first moving frame; for a-b, from the end of the second request (the GET of the page) in the Network
   track to the start of the first moving frame. Also note, from the Main track just before the first moving frame,
   the length of the longest task and its top entry (for example "Paint", "Rasterize", "Commit").
2. **Glass over a scrolling preview.** DevTools → Rendering: tick "Paint flashing". CPU: "No throttling". For each
   chat size (docked, floating with the log closed, floating with the log open, mini), with the pen button on
   screen: record in Performance while scrolling the preview with the wheel or trackpad for 3 seconds without
   pause. Write down: which glass surfaces were over the preview; whether each flashes green on every frame of the
   scroll (yes/no per surface); the average and the worst frame time during the scroll; the count of frames over
   16.7ms and whether they come in a run (sustained) or singly. Untick "Paint flashing".
3. **Rings.** In Elements add the class `busy` to the `.shell` element (if the page takes it off again, add it
   again; or start a real turn). DevTools → Rendering: tick "Layer borders" and "Paint flashing".
   - With the chat docked, then floating: the stop button's ring (`.halt .halo`) turns. Write down whether the ring
     has its own orange layer border (yes/no) and whether it flashes green while turning (never / once / every frame).
   - With the chat as the round button: the same two answers for `.mini-btn .ring`.
   - Open DevTools → Layers, select the ring's layer and copy its "Compositing reasons" and "Paint count" (read the
     count twice, ten seconds apart: it must not have grown).
   Remove the class, untick both options.
4. **Safari, where possible.** Web Inspector → Timelines, with "Layout & Rendering" and "Frames" enabled: repeat
   moves a and c of step 1 and the floating-size scroll of step 2, and write down the longest frame of each. Web
   Inspector → Layers: select each ring and write down its paint count, twice, ten seconds apart. If the installed
   Safari does not run the view transition (the move is instant), write "no view transition" in the row.
5. Create `plans/024-results.md` with exactly this content and fill every cell (use "n/a" where a step could not be
   done, and say why under Notes):

   ```markdown
   # 024 results

   - Date, machine, power: 
   - Chrome version:            Safari version: 
   - Build measured (git rev-parse --short HEAD, plus "working tree" if uncommitted): 

   ## 1. Morphs (240ms view transition)

   | Move | CPU | Longest frame (ms) | Frames over 32ms | Start delay (ms) | Longest task before first frame | Over threshold? (frame > 50ms or delay > 100ms) |
   | --- | --- | --- | --- | --- | --- | --- |
   | a fold | none | | | | | |
   | a fold | 4x | | | | | |
   | b open | none | | | | | |
   | b open | 4x | | | | | |
   | c docked → floating | none | | | | | |
   | c docked → floating | 4x | | | | | |
   | d floating → mini | none | | | | | |
   | d floating → mini | 4x | | | | | |
   | e mini → floating | none | | | | | |
   | e mini → floating | 4x | | | | | |
   | f floating → docked | none | | | | | |
   | f floating → docked | 4x | | | | | |
   | a fold (Safari) | none | | n/a | n/a | n/a | |
   | c docked → floating (Safari) | none | | n/a | n/a | n/a | |

   ## 2. Glass over the scrolling preview (no throttling, 3 seconds)

   | Chat size | Glass on screen | Repaints every frame? (per surface) | Average frame (ms) | Worst frame (ms) | Frames over 16.7ms (sustained or single) | Over threshold? (sustained > 16.7ms) |
   | --- | --- | --- | --- | --- | --- | --- |
   | docked | | | | | | |
   | floating, log closed | | | | | | |
   | floating, log open | | | | | | |
   | mini | | | | | | |
   | floating, log closed (Safari) | | n/a | | | | |

   ## 3. Rings

   | Ring | Own layer? | Compositing reasons | Paint flashing while turning | Paint count at 0s / 10s | Over threshold? (repaints every frame) |
   | --- | --- | --- | --- | --- | --- |
   | .halt .halo, docked | | | | | |
   | .halt .halo, floating | | | | | |
   | .mini-btn .ring | | | | | |
   | .halt .halo (Safari) | n/a | n/a | n/a | | |
   | .mini-btn .ring (Safari) | n/a | n/a | n/a | | |

   ## Verdict

   | Measurement | Fine / follow-up plan needed | Candidate fix to plan |
   | --- | --- | --- |
   | 1. Morphs | | |
   | 2. Glass over scroll | | |
   | 3. Rings | | |

   ## Notes
   ```

   The 4x rows of table 1 are context (how close a slow machine is); the verdict for measurement 1 is taken from
   the unthrottled rows, and a 4x row over the threshold is written under Notes.
6. Run `git diff --stat -- src | tail -1` again: the line is identical to the one from setup.

## Boundaries

- This plan changes NO source: not `src/`, not templates, not tests. The only file it creates is
  `plans/024-results.md`.
- Do NOT apply any candidate fix, even an obvious one; name it in the Verdict table and stop.
- Do NOT measure in a window narrower than 861px (a phone layout has a solid bar and no glass) or with DevTools
  docked so that the page becomes that narrow.
- Do NOT leave the `busy` class, throttling or the Rendering options on after measuring.
- No new dependencies, no scripts added to the repository. If a control named above cannot be found, STOP and
  report instead of measuring something else.

## Verification

- **Mechanical**: `git diff --stat -- src | tail -1` before and after are the same line;
  `git status --short plans/024-results.md` shows the new file; `CARGO_BUILD_JOBS=6 cargo +1.98.0 build --locked`
  finished without error before measuring. No test or lint run is needed: nothing they read has changed.
- **Feel check**: here the measurements are the check. While recording, also look: at `:root { --vt: 2.4s; }` set in
  DevTools (Elements → `<html>` → add the style, removed on reload), run moves a and c once and note under Notes
  whether the preview's picture stays sharp and in place for the whole morph or goes blank or soft, and whether the
  glass bar keeps its blur while it travels. With Rendering → "Emulate CSS prefers-reduced-motion: reduce" on,
  confirm moves a-f are instant (no recording needed) and the rings still turn, slower for `.halt .halo`.
- **Done when**: every cell of `plans/024-results.md` is filled (a number, yes/no, or "n/a" with its reason), the
  Verdict table says "fine" or "follow-up plan needed" for each of the three, and no source file differs from before.
