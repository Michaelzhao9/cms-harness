// The canvas's keys and its Alt-drag as a person uses them, in the admin, in headless Chrome. Node 22, no packages;
// Chrome or Chromium (CHROME=/path/to/chrome if it is not in the usual place). Every press, drag and key goes in
// through the DevTools protocol (Input.dispatchMouseEvent, Input.dispatchKeyEvent) to a browser with no window.
//
//   node tests/fixtures/preview/canvas-keys.mjs <admin url> <served origin> <cookie name=value> <what>
//
// The admin is at the address the server knows itself by; `served` takes each request, as the browser's proxy. The
// page is a row of three cards (.card.k1, .k2, .k3, each a heading and a paragraph) in a section in main; on the list
// page the three cards are one element of the file, written for each item of a list. <what>: escape, select-all,
// widths, alt-copy, moved, list or drawn. Prints one line of JSON, what it saw at each point (`sel`: the element the
// selection box sits on; `boxes`: how many are selected; `n`, `tops`, `lefts`, `ws`: the cards; `p3`: where the third
// card's paragraph is; `drawn`: where the button the page's script draws is; `editing`: the element being typed in;
// `widths`: each width the admin showed, in order), then "RAN in Chrome <version>". Exits 0 when it ran, 1 when it
// could not, 2 when there is no Chrome.
//
// No step waits on the clock: each waits for what the page says (the selection, the width, the bar's note, the line
// of changes), and what must not happen is checked by a later step that must (the widths in the order shown, the
// selection after one more key). The admin is told the person prefers reduced motion: a new width is there at once,
// with no motion for a press to land in.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';

const [url, served, cookie, what] = process.argv.slice(2);
const CHROME = process.env.CHROME || ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser'].find((p) => fs.existsSync(p));
if (!CHROME) { console.log('no Chrome'); process.exit(2); }

const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'canvas-keys-chrome-'));
const chrome = spawn(CHROME, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--no-default-browser-check', `--proxy-server=${served}`, '--proxy-bypass-list=<-loopback>', '--window-size=1440,900', '--disable-features=IsolateSandboxedIframes', '--disable-site-isolation-trials', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
// The profile is removed once Chrome has exited (a busy machine can keep it writing there well after the kill), and a
// file it still holds is no failure of the run: the code is what the run said.
const done = (code) => {
  const end = () => { try { fs.rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); } catch {} process.exit(code); };
  if (chrome.exitCode !== null || chrome.signalCode !== null) return end();
  chrome.once('exit', end);
  setTimeout(end, 10_000);
  chrome.kill();
};
setTimeout(() => { console.log('timed out'); done(1); }, 300_000);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Where the selection is, in the frame: the element the selection box sits on (the box is 3 px out of it).
const STATE = `(() => {
  const box = document.querySelector('#hc-overlay .hc-sel');
  const boxes = [...document.querySelectorAll('#hc-overlay .hc-sel')].filter((b) => !b.hidden).length;
  let sel = 'none';
  if (box && !box.hidden) {
    const b = box.getBoundingClientRect();
    const near = (x, y) => Math.abs(x - y) < 1.5;
    const on = [...document.querySelectorAll('body *')].filter((e) => !e.closest('#hc-overlay')).filter((e) => {
      const r = e.getBoundingClientRect();
      return near(r.left, b.left + 3) && near(r.top, b.top + 3) && near(r.width, b.width - 6) && near(r.height, b.height - 6);
    }).pop();
    if (on) sel = on.localName + (on.className ? '.' + String(on.className).trim().split(/\\s+/).join('.') : '');
  }
  const cards = [...document.querySelectorAll('.card')];
  const r = (x) => Math.round(x);
  const at = (q) => { const e = document.querySelector(q); if (!e) return null; const b = e.getBoundingClientRect(); return [r(b.left), r(b.top)]; };
  const ed = document.querySelector('[data-hc-editing]');
  return { sel, boxes, n: cards.length, tops: cards.map((c) => r(c.getBoundingClientRect().top)), lefts: cards.map((c) => r(c.getBoundingClientRect().left)),
    ws: cards.map((c) => r(c.getBoundingClientRect().width)), p3: at('.k3 p'), drawn: at('button.drawn'), buttons: document.querySelectorAll('button.drawn').length,
    editing: ed ? ed.localName + ':' + ed.textContent : null, selected: ed ? String(getSelection()) : null };
})()`;
const WIDTH = `[...document.querySelector('[data-stage]').classList].filter((c) => c.startsWith('w-')).join(' ')`;
// Every width the admin shows from now on, in order.
const WATCH = `(() => { const s = document.querySelector('[data-stage]'); window.widthsSeen = []; const now = () => [...s.classList].filter((c) => c.startsWith('w-')).join(' ');
  let was = now(); new MutationObserver(() => { const w = now(); if (w !== was) { window.widthsSeen.push(w); was = w; } }).observe(s, { attributes: true, attributeFilter: ['class'] }); return was; })()`;
const NOTE = `(() => { const n = document.querySelector('[data-c-note]'); return n && !n.hidden ? n.textContent.trim() : ''; })()`;
const TOASTS = `[...document.querySelectorAll('[data-toasts] .toast.bad strong')].map((s) => s.textContent.trim())`;
const BAR = `!document.querySelector('[data-cbar]').hidden`;
// The line of changes: how many steps are changes, how many entries the last of them holds, and where the line is.
const LINE = `(() => { const l = JSON.parse(sessionStorage.getItem('hc-line') || 'null'); const c = l ? l.steps.filter((s) => s.id || s.ids) : []; const s = c[c.length - 1]; return { changes: c.length, ids: s ? (s.ids || [s.id]).length : 0, at: l ? l.at : -1 }; })()`;
const NOT_COPIED = /没有复制|not copied/i;

try {
  const ws = await new Promise((resolve, reject) => {
    let buf = '';
    chrome.stderr.on('data', (d) => { buf += d; const m = /DevTools listening on (ws:\S+)/.exec(buf); if (m) resolve(m[1]); });
    chrome.once('exit', () => reject(new Error(`Chrome exited:\n${buf}`)));
  });
  const version = (await (await fetch(`http://127.0.0.1:${new URL(ws).port}/json/version`)).json()).Browser;
  const sock = new WebSocket(ws);
  await new Promise((r) => sock.addEventListener('open', r));
  let id = 0;
  const waiting = new Map();
  // The preview runs in the admin's own process (its sandbox is not a process of its own here): a press is routed to
  // it as on a screen. Its script is reached by its context, the newest of a frame other than the admin's.
  let frameContext = null;
  let mainFrame = null;
  const errors = [];
  const send = (method, params = {}, sessionId) => new Promise((r) => { const n = ++id; waiting.set(n, r); sock.send(JSON.stringify({ id: n, method, params, sessionId })); });
  sock.addEventListener('message', (e) => {
    const m = JSON.parse(e.data);
    if (m.id && waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); return; }
    if (m.method === 'Runtime.executionContextCreated') { const c = m.params.context; if (c.auxData?.isDefault && c.auxData.frameId !== mainFrame) frameContext = c.id; }
    if (m.method === 'Runtime.executionContextDestroyed' && m.params.executionContextId === frameContext) frameContext = null;
    if (m.method === 'Runtime.exceptionThrown') errors.push((m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text).slice(0, 300));
  });
  const { result: { targetId } } = await send('Target.createTarget', { url: 'about:blank' });
  const { result: { sessionId: page } } = await send('Target.attachToTarget', { targetId, flatten: true });
  mainFrame = targetId;
  await send('Runtime.enable', {}, page);
  await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false }, page);
  await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] }, page);
  const [name, ...value] = cookie.split('=');
  await send('Network.setCookie', { name, value: value.join('='), url }, page);
  await send('Page.navigate', { url }, page);

  const evalIn = async (contextId, expression) => {
    const r = (await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true, contextId }, page)).result;
    return r?.exceptionDetails ? null : r?.result?.value;
  };
  const inFrame = (expression) => (frameContext ? evalIn(frameContext, expression) : null);
  const inPage = (expression) => evalIn(undefined, expression);
  // Asks `get` until `ok` holds of what it says, for at most `ms` and at least five times (a slow machine still
  // looks more than once); what it said last.
  const until = async (get, ok, ms = 8000) => {
    const end = Date.now() + ms;
    let v = await get();
    for (let tries = 1; !ok(v) && (Date.now() < end || tries < 5); tries++) { await sleep(100); v = await get(); }
    return v;
  };
  // Headless Chrome draws the frame only when a picture of the page is asked for: the preview's requestAnimationFrame,
  // which moves its boxes, can wait for one for good, and a press can miss the frame. A screen draws every frame;
  // here each look and each press takes a small picture first.
  const pump = () => send('Page.captureScreenshot', { format: 'jpeg', quality: 1 }, page);
  const state = async () => { await pump(); return inFrame(STATE); };
  const width = async () => { await pump(); return inPage(WIDTH); };
  const line = () => inPage(LINE);
  // A point of an element of the frame, on the page: `fx`, `fy` fractions of its box.
  const pointOf = async (sel, fx = 0.5, fy = 0.5) => {
    const r = await inFrame(`(() => { const e = document.querySelector(${JSON.stringify(sel)}); if (!e) return null; const b = e.getBoundingClientRect(); return [b.left, b.top, b.width, b.height]; })()`);
    const f = await inPage(`(() => { const f = document.querySelector('iframe.preview'); const r = f.getBoundingClientRect(); const s = r.width / f.offsetWidth; return [r.left + f.clientLeft * s, r.top + f.clientTop * s, s]; })()`);
    if (!r || !f) throw new Error(`no ${sel} in the frame`);
    return [f[0] + (r[0] + r[2] * fx) * f[2], f[1] + (r[1] + r[3] * fy) * f[2], f[2]];
  };
  // A picture first for a press too: where a press lands in the frame is found from what was drawn last.
  // `modifiers`: 1 Alt, 2 Ctrl, 4 Cmd, 8 Shift, as the protocol counts them.
  const mouse = async (type, x, y, modifiers = 0) => { await pump(); return send('Input.dispatchMouseEvent', { type, x, y, button: 'left', buttons: type === 'mouseReleased' ? 0 : 1, clickCount: 1, modifiers }, page); };
  const click = async (sel, fx, fy) => { const [x, y] = await pointOf(sel, fx, fy); await mouse('mousePressed', x, y); await mouse('mouseReleased', x, y); };
  // Pressed at a point of `sel`, moved by `dx`, `dy` (the frame's pixels) in eight steps, `before` done with the
  // button still down, let go with `mods` held.
  const drag = async (sel, fx, fy, dx, dy, mods = 0, before = null) => {
    const [x, y, s] = await pointOf(sel, fx, fy);
    await mouse('mousePressed', x, y);
    for (let k = 1; k <= 8; k++) { await mouse('mouseMoved', x + (dx * s * k) / 8, y + (dy * s * k) / 8); await state(); }
    if (before) await before();
    await mouse('mouseReleased', x + dx * s, y + dy * s, mods);
  };
  // A key as the keyboard sends it. `ime`: as a key an input method takes while it composes (key code 229, no text).
  const CODES = { Escape: ['Escape', 27], Enter: ['Enter', 13], ArrowRight: ['ArrowRight', 39], a: ['KeyA', 65], z: ['KeyZ', 90], 1: ['Digit1', 49], 2: ['Digit2', 50], 3: ['Digit3', 51] };
  const key = async (k, mods = 0, commands = [], ime = false) => {
    const [code, real] = CODES[k];
    const vk = ime ? 229 : real;
    const text = mods || ime ? undefined : k === 'Enter' ? '\r' : k.length === 1 ? k : undefined;
    const common = { key: k, code, windowsVirtualKeyCode: vk, nativeVirtualKeyCode: vk, modifiers: mods };
    await send('Input.dispatchKeyEvent', { type: text ? 'keyDown' : 'rawKeyDown', text, unmodifiedText: text, commands, ...common }, page);
    await send('Input.dispatchKeyEvent', { type: 'keyUp', ...common }, page);
  };
  // An element selected with a click (by default .k2, on its padding: not on its heading or its paragraph), and the
  // admin's bar over it.
  const selectCard = async (sel = '.k2', want = 'div.card.k2', fx = 0.04, fy = 0.08) => {
    let s = null;
    for (let i = 0; i < 3 && s?.sel !== want; i++) { await click(sel, fx, fy); s = await until(state, (v) => v?.sel === want, 3000); }
    await until(() => inPage(BAR), (b) => b, 5000);
    return s;
  };
  // Its heading being typed in: selected, then Enter.
  const typeInHeading = async () => {
    let s = null;
    for (let i = 0; i < 3 && !s?.editing; i++) {
      await selectCard('.k2 h3', 'h3', 0.5, 0.5);
      await key('Enter');
      s = await until(state, (v) => v?.editing, 3000);
    }
    return s;
  };
  // The keys go to the admin, not the frame: what has the focus there is the admin's own page.
  const focusAdmin = () => inPage(`(() => { document.activeElement?.blur(); return document.activeElement === document.body; })()`);
  // Undo (or redo) with the admin's own Cmd+Z: the page may be loading again meanwhile.
  const undo = async (redo = false) => { await focusAdmin(); await key('z', redo ? 12 : 4); };
  const backAt = (start) => (s) => s?.n === start.n && s.tops.every((t, i) => t === start.tops[i]) && s.lefts.every((l, i) => l === start.lefts[i]);

  // The page in the frame, its script ready to take a click.
  const ready = await until(() => inFrame(`!!document.querySelector('.card') && !!document.querySelector('#hc-overlay') && (${what !== 'drawn'} || !!document.querySelector('button.drawn'))`), (v) => v, 60000);
  if (!ready) throw new Error(`the preview never showed the page: ${await inFrame('document.body && document.body.outerHTML.slice(0, 1500)')} ${JSON.stringify(errors)}`);
  const seen = { start: await state(), width: await inPage(WATCH) };

  if (what === 'escape') {
    seen.selected = await selectCard();
    for (const [at, want] of [['one_out', 'section.row'], ['two_out', 'main'], ['three_out', 'none']]) {
      await key('Escape');
      seen[at] = await until(state, (s) => s?.sel === want, 5000);
    }
    // Pressed in the admin, the frame not focused.
    await selectCard();
    seen.admin_focused = await focusAdmin();
    await key('Escape');
    seen.admin_out = await until(state, (s) => s?.sel === 'section.row', 5000);
    // With a menu of the admin open, Escape closes the menu and the selection stays: the next Escape goes one out.
    await selectCard();
    await focusAdmin();
    await inPage(`document.querySelector('details[data-menu]').open = true`);
    await key('Escape');
    seen.menu_closed = await inPage(`!document.querySelector('details[data-menu][open]')`);
    await key('Escape');
    seen.menu_then = await until(state, (s) => s?.sel === 'section.row', 5000);
    seen.menu_after = await state();
    await key('Escape');
    seen.menu_third = await until(state, (s) => s?.sel === 'main', 5000);
    // Escape during a drag: it is called off, the card is where it was and stays selected. The button is held on
    // past the time a click's own swallowing lasts (400 ms) and let go outside the card: the release does nothing.
    const held = async () => { await key('Escape'); await sleep(600); };
    await selectCard();
    await drag('.k2', 0.04, 0.08, 40, 200, 0, async () => { seen.dragging = await state(); await held(); });
    seen.drag_off = await until(state, (s) => backAt(seen.start)(s) && s.sel === 'div.card.k2', 5000);
    // The same during a resize from its corner, let go over the next card.
    await drag('#hc-overlay .hc-handle[data-dir="se"]', 0.5, 0.5, 120, -40, 0, async () => { seen.sizing = await state(); await held(); });
    seen.size_off = await until(state, (s) => s?.ws[1] === seen.start.ws[1] && s.sel === 'div.card.k2', 5000);
    // While the heading is typed in: keys an input method takes (Enter, then Escape) leave the typing as it is; the
    // plain Escape ends it, the heading still selected.
    seen.typing = await typeInHeading();
    await key('Enter', 0, [], true);
    await key('Escape', 0, [], true);
    seen.ime = await state();
    await key('Escape');
    seen.typing_escape = await until(state, (s) => !s?.editing && s?.sel === 'h3', 3000);
    seen.end = await state();
  } else if (what === 'select-all') {
    seen.selected = await selectCard();
    await key('a', 4);
    seen.all = await until(state, (s) => s?.boxes === 3, 5000);
    seen.note = await until(() => inPage(NOTE), (n) => n, 5000);
    await key('Escape');
    seen.all_escape = await until(state, (s) => s?.boxes === 0, 5000);
    // Pressed in the admin, the frame not focused.
    await selectCard();
    seen.admin_focused = await focusAdmin();
    await key('a', 4);
    seen.admin_all = await until(state, (s) => s?.boxes === 3, 5000);
    await key('Escape');
    await until(state, (s) => s?.boxes === 0, 5000);
    // Pressed while the heading is typed in: the browser's own select-all of the words, nothing else.
    seen.typing = await typeInHeading();
    await key('a', 4, ['selectAll']);
    seen.typing_all = await until(state, (s) => s?.selected === 'Two', 3000);
    await key('Escape');
    seen.end = await until(state, (s) => !s?.editing, 3000);
  } else if (what === 'widths') {
    await selectCard();
    for (const [k, want] of [['2', 'w-tablet'], ['3', 'w-mobile'], ['1', 'w-desktop']]) {
      await key(k);
      seen['key_' + k] = await until(width, (w) => w === want, 5000);
    }
    // Pressed in the admin, the frame not focused.
    await selectCard();
    seen.admin_focused = await focusAdmin();
    await key('2');
    seen.admin_2 = await until(width, (w) => w === 'w-tablet', 5000);
    await key('1');
    seen.admin_1 = await until(width, (w) => w === 'w-desktop', 5000);
    // With Alt or Ctrl held, a digit is not a width.
    await selectCard();
    await key('2', 1);
    await key('2', 2);
    // While the heading is typed in: the digit is typed.
    seen.typing = await typeInHeading();
    await key('3');
    seen.typing_3 = await until(state, (s) => s?.editing && s.editing !== 'h3:Two', 3000);
    await key('Escape');
    await until(state, (s) => !s?.editing, 3000);
    // Pressed in a field of the admin: the address.
    await inPage(`(() => { const a = document.querySelector('#addr'); a.focus(); a.select(); })()`);
    await key('2');
    seen.field_2 = await until(() => inPage(`document.querySelector('#addr').value`), (v) => v === '2', 3000);
    // Last, 3 and 1 pressed in the admin: every width the admin showed was one of these presses.
    await focusAdmin();
    await key('3');
    await until(width, (w) => w === 'w-mobile', 5000);
    await key('1');
    await until(width, (w) => w === 'w-desktop', 5000);
    seen.widths = await inPage('window.widthsSeen');
    seen.end = await state();
  } else if (what === 'alt-copy') {
    // .k2 (published moved 40 px right) pressed on its padding, dragged 30 px right and 170 down, let go with Alt.
    await selectCard();
    await drag('.k2', 0.04, 0.08, 30, 170, 1);
    // The copy is made, the page loaded again and the copy put where it was let go.
    seen.copied = await until(state, (st) => st?.n === 4 && st.tops.some((t) => t > st.tops[0] + 100), 15000);
    // The copy's place saved and joined to the copy's step: the line's last step is the two changes.
    seen.line = await until(line, (l) => l?.ids === 2, 15000);
    seen.copied_still = await state();
    await undo();
    seen.undone = await until(state, (st) => st?.n === 3 && st.tops.every((t) => t === st.tops[0]), 15000);
    // Done again: the copy and its place come back together.
    await undo(true);
    seen.redone = await until(state, (st) => st?.n === 4 && st.tops.some((t) => t > st.tops[0] + 100), 15000);
    await undo();
    seen.end = await until(state, (st) => st?.n === 3 && st.tops.every((t) => t === st.tops[0]), 15000);
    seen.line_end = await line();
  } else if (what === 'moved') {
    // A copy the server refuses (the paragraph's end is not written in the file): said, and the paragraph is back.
    await selectCard('.k3 p', 'p', 0.5, 0.5);
    await drag('.k3 p', 0.5, 0.5, 0, 120, 1);
    seen.refused_toasts = await until(() => inPage(TOASTS), (t) => t?.length > 0, 10000);
    seen.refused = await state();
    // Several selected and let go with Alt: they are moved, and the bar says they were not copied.
    await selectCard();
    await key('a', 4);
    seen.all = await until(state, (s) => s?.boxes === 3, 5000);
    await drag('.k2', 0.04, 0.08, 30, 170, 1);
    seen.many = await until(state, (s) => s?.n === 3 && s.tops.every((t) => t > seen.start.tops[0] + 100), 10000);
    seen.many_note = await until(() => inPage(NOTE), (n) => NOT_COPIED.test(n), 5000);
    seen.many_line = await until(line, (l) => l?.ids === 3, 10000);
    seen.many_note_after = await inPage(NOTE);
    await undo();
    seen.many_undone = await until(state, backAt(seen.start), 15000);
    // An arrow press and at once a width: the press is saved for the width it was made at.
    await selectCard();
    await key('ArrowRight');
    await key('2');
    seen.nudge_width = await until(width, (w) => w === 'w-tablet', 5000);
    seen.nudge_line = await until(line, (l) => l?.ids === 1, 10000);
    await focusAdmin();
    await key('1');
    await until(width, (w) => w === 'w-desktop', 5000);
    await undo();
    seen.nudge_undone = await until(line, (l) => l?.at < seen.nudge_line.at, 10000);
    seen.end = await until(state, backAt(seen.start), 15000);
  } else if (what === 'list') {
    // A card of a list let go with Alt: every card moves (they are one element of the file), none is copied.
    await selectCard('.row .card:nth-child(2)', 'div.card');
    await drag('.row .card:nth-child(2)', 0.04, 0.08, 30, 170, 1);
    seen.moved = await until(state, (s) => s?.tops.every((t) => t > seen.start.tops[0] + 100), 15000);
    seen.note = await until(() => inPage(NOTE), (n) => NOT_COPIED.test(n), 5000);
    seen.line = await until(line, (l) => l?.changes === 1, 10000);
    seen.note_after = await inPage(NOTE);
    await undo();
    seen.end = await until(state, backAt(seen.start), 15000);
  } else if (what === 'drawn') {
    // The button the page's script draws, let go with Alt: moved, and the bar says it was not copied.
    await selectCard();
    await drag('button.drawn', 0.5, 0.5, 0, 120, 1);
    seen.moved = await until(state, (s) => s?.drawn && s.drawn[1] > seen.start.drawn[1] + 100, 10000);
    seen.note = await until(() => inPage(NOTE), (n) => NOT_COPIED.test(n), 5000);
    seen.line = await until(line, (l) => l?.changes === 1, 10000);
    seen.note_after = await inPage(NOTE);
    await undo();
    seen.undone = await until(state, (s) => s?.drawn && s.drawn[1] === seen.start.drawn[1], 15000);
    // Selected with a long press (the button keeps a quick one), Cmd+A selects no more: Escape then goes out to
    // what holds it, as from one selected element.
    const [bx, by] = await pointOf('button.drawn');
    await mouse('mousePressed', bx, by);
    await sleep(400);
    await mouse('mouseReleased', bx, by);
    seen.drawn_selected = await until(state, (s) => s?.sel === 'button.drawn', 5000);
    await key('a', 4);
    seen.drawn_all = await state();
    await key('Escape');
    seen.drawn_out = await until(state, (s) => s?.sel === 'section.row', 5000);
    // A digit typed into a field inside a shadow root is typed; 3 pressed after it shows the phone width.
    await selectCard();
    const FIELD = `document.querySelector('x-search').shadowRoot.querySelector('input')`;
    await inFrame(`${FIELD}.focus()`);
    await key('2');
    seen.shadow = await until(() => inFrame(`${FIELD}.value`), (v) => v === '2', 3000);
    await inFrame(`${FIELD}.blur()`);
    await key('3');
    await until(width, (w) => w === 'w-mobile', 5000);
    await key('1');
    await until(width, (w) => w === 'w-desktop', 5000);
    seen.widths = await inPage('window.widthsSeen');
    seen.end = await state();
  } else throw new Error(`no such run: ${what}`);
  seen.width_end = await inPage(WIDTH);
  seen.errors = errors;
  console.log(JSON.stringify(seen));
  console.log(`RAN in Chrome ${version}`);
  done(0);
} catch (e) {
  console.log(String(e?.stack || e));
  done(1);
}
