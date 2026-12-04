// The canvas's keys and its Alt-drag as a person uses them, in the admin, in headless Chrome. Node 22, no packages;
// Chrome or Chromium (CHROME=/path/to/chrome if it is not in the usual place). Every press, drag and key goes in
// through the DevTools protocol (Input.dispatchMouseEvent, Input.dispatchKeyEvent) to a browser with no window.
//
//   node tests/fixtures/preview/canvas-keys.mjs <admin url> <served origin> <cookie name=value> <what>
//
// The admin is at the address the server knows itself by; `served` takes each request, as the browser's proxy. The
// page is a row of three cards (.card.k1, .k2, .k3, each a heading and a paragraph) in a section in main. <what>:
// escape, select-all, widths or alt-copy. Prints one line of JSON, what it saw at each point (`sel`: the element the
// selection box sits on; `boxes`: how many are selected; `n`, `tops`, `lefts`: the cards; `editing`: the element being
// typed in; `width`: the width the admin shows), then "RAN in Chrome <version>". Exits 0 when it ran, 1 when it
// could not, 2 when there is no Chrome.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';

const [url, served, cookie, what] = process.argv.slice(2);
const CHROME = process.env.CHROME || ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser'].find((p) => fs.existsSync(p));
if (!CHROME) { console.log('no Chrome'); process.exit(2); }

const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'canvas-keys-chrome-'));
const chrome = spawn(CHROME, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--no-default-browser-check', `--proxy-server=${served}`, '--proxy-bypass-list=<-loopback>', '--window-size=1440,900', '--disable-features=IsolateSandboxedIframes', '--disable-site-isolation-trials', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
const done = (code) => { chrome.kill(); setTimeout(() => { fs.rmSync(profile, { recursive: true, force: true }); process.exit(code); }, 500); };
setTimeout(() => { console.log('timed out'); done(1); }, 120_000);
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
  const ed = document.querySelector('[data-hc-editing]');
  return { sel, boxes, n: cards.length, tops: cards.map((c) => r(c.getBoundingClientRect().top)), lefts: cards.map((c) => r(c.getBoundingClientRect().left)),
    editing: ed ? ed.localName + ':' + ed.textContent : null, selected: ed ? String(getSelection()) : null };
})()`;
const WIDTH = `[...document.querySelector('[data-stage]').classList].filter((c) => c.startsWith('w-')).join(' ')`;
const NOTE = `(() => { const n = document.querySelector('[data-c-note]'); return n && !n.hidden ? n.textContent.trim() : ''; })()`;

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
  const [name, ...value] = cookie.split('=');
  await send('Network.setCookie', { name, value: value.join('='), url }, page);
  await send('Page.navigate', { url }, page);

  const evalIn = async (contextId, expression) => {
    const r = (await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true, contextId }, page)).result;
    return r?.exceptionDetails ? null : r?.result?.value;
  };
  const inFrame = (expression) => (frameContext ? evalIn(frameContext, expression) : null);
  const inPage = (expression) => evalIn(undefined, expression);
  // Asks `get` until `ok` holds of what it says, for at most `ms`; what it said last.
  const until = async (get, ok, ms = 8000) => {
    const end = Date.now() + ms;
    let v = await get();
    while (!ok(v) && Date.now() < end) { await sleep(100); v = await get(); }
    return v;
  };
  // Headless Chrome draws the frame only when a picture of the page is asked for: the preview's requestAnimationFrame,
  // which moves its boxes, can wait for one for good, and a press can miss the frame. A screen draws every frame;
  // here each look and each press takes a small picture first.
  const pump = () => send('Page.captureScreenshot', { format: 'jpeg', quality: 1 }, page);
  const state = async () => { await pump(); return inFrame(STATE); };
  // A point of an element of the frame, on the page: `fx`, `fy` fractions of its box.
  const pointOf = async (sel, fx = 0.5, fy = 0.5) => {
    const r = await inFrame(`(() => { const e = document.querySelector(${JSON.stringify(sel)}); if (!e) return null; const b = e.getBoundingClientRect(); return [b.left, b.top, b.width, b.height]; })()`);
    const f = await inPage(`(() => { const f = document.querySelector('iframe.preview'); const r = f.getBoundingClientRect(); const s = r.width / f.offsetWidth; return [r.left + f.clientLeft * s, r.top + f.clientTop * s, s]; })()`);
    if (!r || !f) throw new Error(`no ${sel} in the frame`);
    return [f[0] + (r[0] + r[2] * fx) * f[2], f[1] + (r[1] + r[3] * fy) * f[2], f[2]];
  };
  // A picture first for a press too: where a press lands in the frame is found from what was drawn last.
  const mouse = async (type, x, y, modifiers = 0) => { await pump(); return send('Input.dispatchMouseEvent', { type, x, y, button: 'left', buttons: type === 'mouseReleased' ? 0 : 1, clickCount: 1, modifiers }, page); };
  const click = async (sel, fx, fy) => { const [x, y] = await pointOf(sel, fx, fy); await mouse('mousePressed', x, y); await mouse('mouseReleased', x, y); };
  // A key as the keyboard sends it; `mods`: 1 Alt, 4 Cmd, as the protocol counts them.
  const CODES = { Escape: ['Escape', 27], Enter: ['Enter', 13], a: ['KeyA', 65], z: ['KeyZ', 90], 1: ['Digit1', 49], 2: ['Digit2', 50], 3: ['Digit3', 51] };
  const key = async (k, mods = 0, commands = []) => {
    const [code, vk] = CODES[k];
    const text = mods ? undefined : k === 'Enter' ? '\r' : k.length === 1 ? k : undefined;
    const common = { key: k, code, windowsVirtualKeyCode: vk, nativeVirtualKeyCode: vk, modifiers: mods };
    await send('Input.dispatchKeyEvent', { type: text ? 'keyDown' : 'rawKeyDown', text, unmodifiedText: text, commands, ...common }, page);
    await send('Input.dispatchKeyEvent', { type: 'keyUp', ...common }, page);
  };
  // The card .k2 selected with a click on its padding (not on its heading or its paragraph).
  const selectCard = async () => {
    let s = null;
    for (let i = 0; i < 3 && s?.sel !== 'div.card.k2'; i++) { await click('.k2', 0.04, 0.08); s = await until(state, (v) => v?.sel === 'div.card.k2', 3000); }
    return s;
  };
  // Its heading being typed in: selected, then Enter.
  const typeInHeading = async () => {
    await click('.k2 h3');
    await until(state, (s) => s?.sel === 'h3');
    await key('Enter');
    return until(state, (s) => s?.editing);
  };
  // The keys go to the admin, not the frame: what has the focus there is the admin's own page.
  const focusAdmin = () => inPage(`(() => { document.activeElement?.blur(); return document.activeElement === document.body; })()`);

  // The page in the frame, its script ready to take a click.
  const ready = await until(() => inFrame(`!!document.querySelector('.k2') && !!document.querySelector('#hc-overlay')`), (v) => v, 20000);
  if (!ready) throw new Error('the preview never showed the page');
  await sleep(1500);
  const seen = { start: await state(), width: await inPage(WIDTH) };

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
    // Pressed while the heading is typed in: the typing ends, the heading stays selected.
    seen.typing = await typeInHeading();
    await key('Escape');
    seen.typing_escape = await until(state, (s) => !s?.editing, 3000);
    await sleep(800);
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
    await sleep(800);
    seen.typing_all = await state();
    await key('Escape');
    await sleep(800);
    seen.end = await state();
  } else if (what === 'widths') {
    await selectCard();
    for (const [k, want] of [['2', 'w-tablet'], ['3', 'w-mobile'], ['1', 'w-desktop']]) {
      await key(k);
      seen['key_' + k] = await until(() => inPage(WIDTH), (w) => w === want, 5000);
      await sleep(1000);
    }
    // Pressed in the admin, the frame not focused.
    await selectCard();
    seen.admin_focused = await focusAdmin();
    await key('2');
    seen.admin_2 = await until(() => inPage(WIDTH), (w) => w === 'w-tablet', 5000);
    await sleep(1000);
    await key('1');
    seen.admin_1 = await until(() => inPage(WIDTH), (w) => w === 'w-desktop', 5000);
    await sleep(800);
    // Pressed while the heading is typed in: the digit is typed.
    seen.typing = await typeInHeading();
    await key('3');
    await sleep(800);
    seen.typing_3 = { width: await inPage(WIDTH), state: await state() };
    await key('Escape');
    await sleep(800);
    // Pressed in a field of the admin: the address.
    await inPage(`(() => { const a = document.querySelector('#addr'); a.focus(); a.select(); })()`);
    await key('2');
    await sleep(800);
    seen.field_2 = { width: await inPage(WIDTH), value: await inPage(`document.querySelector('#addr').value`) };
    seen.end = await state();
  } else if (what === 'alt-copy') {
    // Pressed on .k2's padding, dragged 30 px right and 170 down, let go with Alt held.
    const [x, y, s] = await pointOf('.k2', 0.04, 0.08);
    await mouse('mousePressed', x, y);
    for (let k = 1; k <= 8; k++) { await mouse('mouseMoved', x + (30 * s * k) / 8, y + (170 * s * k) / 8); await state(); }
    await mouse('mouseReleased', x + 30 * s, y + 170 * s, 1);
    // The copy is made, the page loaded again and the copy put where it was let go.
    seen.copied = await until(state, (st) => st?.n === 4 && st.tops.some((t) => t > st.tops[0] + 100), 15000);
    // The copy's place saved and joined to the copy's step: the line's last step is the two changes.
    const LAST = `(() => { const l = JSON.parse(sessionStorage.getItem('hc-line') || 'null'); const c = l ? l.steps.filter((s) => s.id || s.ids) : []; const s = c[c.length - 1]; return l ? { changes: c.length, ids: s ? (s.ids || [s.id]).length : 0 } : null; })()`;
    seen.line = await until(() => inPage(LAST), (l) => l?.ids === 2, 15000);
    await sleep(500);
    seen.copied_still = await state();
    await key('z', 4);
    seen.undone = await until(state, (st) => st?.n === 3 && st.tops.every((t) => t === st.tops[0]), 15000);
    await sleep(1500);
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
