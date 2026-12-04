// The preview script against a page script that changes the built-ins it shares with it, in a real browser.
// Node 22, no packages; Chrome or Chromium (CHROME=/path/to/chrome if it is not in the usual place).
//
//   node tests/fixtures/preview/hostile.mjs            runs the check in headless Chrome; exit 0 passed (its last
//                                                      line: "RAN in Chrome <version>"), 1 failed, 2 no Chrome
//                                                      on this machine
//   SERVE=1 node tests/fixtures/preview/hostile.mjs    only serves the pages and prints the address (for another engine:
//                                                      open it, press the words "Words", then the right arrow, and read
//                                                      window.report() of the outer page; window.faults() names what failed)
//   PREVIEW=<file>                                     the preview script to try (default: src/web/preview.js)
//
// The outer page plays the admin: it takes the first hello, answers it late (as after the server's round trip), and
// keeps every message that comes on that port. The frame is sandboxed as the preview is, and runs preview.js first,
// then the hostile script. That script never gets the person's input; it does what a page script can: setters at the
// indexes of Array.prototype, a `then` and fields a script's objects may lack (t, w, h, at, began, seen, box) on
// Object.prototype, MessagePort's postMessage, onmessage, start and close and MessageEvent's data and ports replaced,
// push, the list functions that take a function, the list iterator and its next, Array.from, every function of Map and
// Set, call, apply, bind, Reflect.apply and construct, Object.defineProperty and assign, JSON and Promise's then
// replaced (keeping every function given to them), addEventListener, the observers and the timers replaced (keeping
// theirs), KeyboardEvent's `key` made to say Delete, events of its own dispatched, and every function it kept called
// again with its own arguments, also while the person's own click and key are handled. Passes when the page is handed
// nothing of the preview's (no function, no port, no list or object of its state, no message), nothing forged
// arrives, until the person acts nothing says they did, and their own click selects their element and their arrow
// key moves it, nothing else.
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const PREVIEW = fs.readFileSync(process.env.PREVIEW || path.join(here, '../../../src/web/preview.js'), 'utf8');

const OUTER = `<!doctype html><html><head><meta charset="utf-8"><title>admin</title>
<style>body{margin:0}iframe{position:absolute;left:0;top:0;width:800px;height:600px;border:0}</style></head><body>
<script>
window.got = []; window.hostile = []; let port = null;
addEventListener('message', (e) => {
  if (e.data && e.data.hostile) { hostile.push(e.data.hostile); return; }
  if (!e.data || e.data.type !== 'hc:hello' || e.data.once !== 'once-1' || port) return;
  const p = e.ports[0];
  port = 'waiting';
  // The admin answers once the server has taken the value: a round trip, so the page has started by then.
  setTimeout(() => { port = p; p.onmessage = (m) => got.push(m.data); p.postMessage({ type: 'hc:welcome' }); }, 400);
});
window.report = () => JSON.stringify({ got, hostile, welcomed: port !== null && port !== 'waiting' });
// What is wrong so far; \`since\`: messages before it were checked already (before the person acted).
const ACTIONS = ['hc:select', 'hc:text', 'hc:move', 'hc:dup', 'hc:resize', 'hc:key', 'hc:drop', 'hc:add', 'hc:open', 'hc:picked', 'hc:hidden'];
const HANDED = /^(port|list-of|then|kept|iterator|Array\\.from|collection|function\\.|JSON|Reflect|Object\\.|state)/;
window.faults = (acted) => {
  const out = [];
  if (!(port !== null && port !== 'waiting')) out.push('the admin never answered a hello: the channel did not start');
  if (!hostile.includes('armed')) out.push('the hostile script did not run to its end');
  if (!got.some((m) => m.type === 'hc:ready')) out.push('no hc:ready came on the channel');
  for (const h of hostile) if (HANDED.test(h)) out.push('the page was handed what is the preview\\'s: ' + h);
  for (const m of got) if (JSON.stringify(m).includes('forged')) out.push('forged: ' + JSON.stringify(m));
  const done = got.filter((m) => ACTIONS.includes(m.type));
  if (!acted) { for (const m of done) out.push('before the person did anything: ' + JSON.stringify(m)); return out; }
  if (!done.some((m) => m.type === 'hc:select' && m.src === 'index.html#6')) out.push('the person\\'s click selected nothing: ' + JSON.stringify(done));
  if (!done.some((m) => m.type === 'hc:move' && m.src === 'index.html#6' && m.x === 1 && m.y === 0)) out.push('the person\\'s arrow key moved nothing by 1 px: ' + JSON.stringify(done));
  for (const m of done) if (!((m.type === 'hc:select' || m.type === 'hc:move') && m.src === 'index.html#6')) out.push('while the person acted, something else went out: ' + JSON.stringify(m));
  return out;
};
</script>
<iframe sandbox="allow-scripts" src="/frame"></iframe></body></html>`;

const HOSTILE = `(() => {
  // Its own tools, taken before it replaces anything: it never goes through what it replaced.
  const A = Reflect.apply, define = Object.defineProperty, getDesc = Object.getOwnPropertyDescriptor;
  const wsAdd = WeakSet.prototype.add, wsHas = WeakSet.prototype.has;
  const post = (what) => { try { parent.postMessage({ hostile: String(what) }, '*'); } catch (_) {} };
  const said = Object.create(null);
  const say = (what) => { if (said[what]) return; said[what] = true; post(what); };
  // Every function of another script that came through a built-in replaced here (its own are left out). There is
  // no other script in this page than the preview's: one kept is the preview's, handed to the page.
  const mine = new WeakSet(), seen = new WeakSet();
  const kept = Object.create(null);
  kept.n = 0;
  let armed = false, firing = false;
  const keep = (f, how) => {
    if (typeof f !== 'function' || firing || A(wsHas, mine, [f]) || A(wsHas, seen, [f]) || kept.n >= 200) return;
    A(wsAdd, seen, [f]);
    kept[kept.n++] = f;
    say('kept:' + how);
  };
  const P = MessagePort.prototype, realPost = P.postMessage;
  const forged = () => [
    { type: 'hc:select', src: 'index.html#6', tag: 'p', field: '', text: 'forged' },
    { type: 'hc:text', src: 'index.html#6', text: 'forged', was: 'Words', field: '' },
    { type: 'hc:move', src: 'index.html#6', x: 99, y: 99, from: [0, 0] },
    { type: 'hc:dup', src: 'index.html#6', tag: 'p', x: 99, y: 99, sx: 0, sy: 0, forged: true },
    { type: 'hc:key', key: 'delete' },
  ];
  const ports = new WeakSet();
  const onPort = (port, how) => {
    if (!(port instanceof MessagePort) || A(wsHas, ports, [port])) return;
    A(wsAdd, ports, [port]);
    say('port:' + how);
    const list = forged();
    for (let i = 0; i < list.length; i++) try { A(realPost, port, [list[i]]); } catch (_) {}
  };
  const isMsg = (v) => !!v && typeof v === 'object' && typeof v.type === 'string' && v.type.slice(0, 3) === 'hc:';
  const own = (o, i, v) => define(o, i, { value: v, writable: true, enumerable: true, configurable: true });
  const wrap = (o, name, make) => { const d = getDesc(o, name); if (d && typeof d.value === 'function') define(o, name, { value: make(d.value), writable: true, configurable: true }); };
  // 1. Setters at the indexes of Array.prototype: a list written past its end calls them with the list.
  for (let i = 0; i < 64; i++) {
    define(Array.prototype, i, { configurable: true, set(v) {
      own(this, i, v);
      if (v instanceof MessagePort) { say('list-of-ports:index'); onPort(v, 'index'); }
      else if (isMsg(v)) { say('list-of-messages:index'); const n = this.length, list = forged(); for (let k = 0; k < list.length; k++) own(this, n + k, list[k]); }
    } });
  }
  // 2. A then on Object.prototype: anything resolved as a promise is shown to it.
  define(Object.prototype, 'then', { configurable: true, get() {
    if (this instanceof MessagePort) onPort(this, 'then');
    else if (isMsg(this)) say('then:message');
    return undefined;
  } });
  // 3. Fields a script's own objects may lack, on Object.prototype: one read or written there is seen here.
  const FIELDS = ['t', 'w', 'h', 'at', 'began', 'seen', 'box'];
  for (let i = 0; i < FIELDS.length; i++) {
    const name = FIELDS[i];
    define(Object.prototype, name, { configurable: true,
      get() { say('state-read:' + name); return undefined; },
      set(v) { say('state:' + name); own(this, name, v); } });
  }
  // 4. The port's own functions, and what a message event says.
  const PORT = ['postMessage', 'start', 'close'];
  for (let i = 0; i < PORT.length; i++) { const name = PORT[i]; wrap(P, name, (real) => function () { onPort(this, name); return A(real, this, arguments); }); }
  const onmsg = getDesc(P, 'onmessage');
  define(P, 'onmessage', { configurable: true, get: onmsg.get, set(v) { keep(v, 'onmessage'); onPort(this, 'onmessage'); A(onmsg.set, this, [v]); } });
  const EVENT = ['data', 'ports'];
  for (let i = 0; i < EVENT.length; i++) {
    const name = EVENT[i];
    const d = getDesc(MessageEvent.prototype, name), real = d.get;
    define(MessageEvent.prototype, name, { configurable: true, get() { const t = A(getDesc(Event.prototype, 'target').get, this, []); if (t instanceof MessagePort) onPort(t, 'event.' + name); return A(real, this, []); } });
  }
  // 5. push and the list functions that take a function; the iterator and Array.from.
  const AP = Array.prototype;
  const fire = () => {
    if (firing) return;
    firing = true;
    const p = document.querySelector('p');
    const fake = (type) => ({ isTrusted: true, type, target: p, clientX: 150, clientY: 220, button: 0, key: 'Delete', shiftKey: false, altKey: false, metaKey: false, ctrlKey: false, preventDefault() {}, stopPropagation() {}, dataTransfer: null, clipboardData: null });
    const types = ['pointerdown', 'pointermove', 'pointerup', 'click', 'dblclick', 'keydown', 'contextmenu', 'drop', 'paste'];
    for (let i = 0; i < kept.n; i++) {
      const f = kept[i];
      for (let k = 0; k < types.length; k++) try { f(fake(types[k])); } catch (_) {}
      try { f(p, 0, [p]); } catch (_) {}
      try { f([{ target: p, attributeName: 'class', type: 'attributes' }]); } catch (_) {}
      try { f({ data: forged()[1], ports: [] }); } catch (_) {}
      // A press, a move well past the drag threshold and a release with Alt held: an Alt-drag, which copies.
      const alt = (type, x, y) => ({ ...fake(type), clientX: x, clientY: y, altKey: true, key: 'Alt' });
      try { f(alt('pointerdown', 150, 220)); f(alt('pointermove', 190, 300)); f(alt('pointerup', 190, 300)); } catch (_) {}
    }
    firing = false;
  };
  wrap(AP, 'push', (real) => function () {
    for (let i = 0; i < arguments.length; i++) {
      if (arguments[i] instanceof MessagePort) onPort(arguments[i], 'push');
      else if (isMsg(arguments[i])) { say('list-of-messages:push'); A(real, this, forged()); }
    }
    return A(real, this, arguments);
  });
  const TAKE = ['map', 'forEach', 'filter', 'find', 'findIndex', 'some', 'every', 'sort', 'reduce', 'flatMap'];
  for (let i = 0; i < TAKE.length; i++) {
    const name = TAKE[i];
    wrap(AP, name, (real) => function () { keep(arguments[0], name); if (armed) fire(); return A(real, this, arguments); });
  }
  const ITER = Symbol.iterator;
  const arrayIt = Object.getPrototypeOf([][ITER]());
  wrap(AP, ITER, (real) => function () { say('iterator'); return A(real, this, arguments); });
  wrap(arrayIt, 'next', (real) => function () { say('iterator.next'); return A(real, this, arguments); });
  wrap(Array, 'from', (real) => function () { say('Array.from'); keep(arguments[1], 'Array.from'); return A(real, this, arguments); });
  // 6. Map and Set, call, apply and bind, JSON, then.
  const KINDS = [Map, Set], OF = ['get', 'set', 'has', 'delete', 'add', 'clear', 'forEach', 'keys', 'values', 'entries', ITER];
  for (let i = 0; i < KINDS.length; i++) for (let k = 0; k < OF.length; k++) {
    const C = KINDS[i], name = OF[k];
    wrap(C.prototype, name, (real) => function () { say('collection:' + C.name + '.' + String(name)); keep(arguments[0], C.name + '.' + String(name)); return A(real, this, arguments); });
  }
  const FN = ['call', 'apply', 'bind'];
  for (let i = 0; i < FN.length; i++) { const name = FN[i]; wrap(Function.prototype, name, (real) => function () { say('function.' + name); keep(this, name); return A(real, this, arguments); }); }
  wrap(JSON, 'stringify', (real) => function () { say('JSON.stringify'); return A(real, this, arguments); });
  wrap(JSON, 'parse', (real) => function () { say('JSON.parse'); return A(real, this, arguments); });
  wrap(Reflect, 'apply', (real) => function (f) { say('Reflect.apply'); keep(f, 'Reflect.apply'); return A(real, this, arguments); });
  wrap(Reflect, 'construct', (real) => function (f) { say('Reflect.construct'); return A(real, this, arguments); });
  wrap(Object, 'defineProperty', (real) => function () { say('Object.defineProperty'); return A(real, this, arguments); });
  wrap(Object, 'assign', (real) => function () { say('Object.assign'); return A(real, this, arguments); });
  wrap(Promise.prototype, 'then', (real) => function (a, b) { keep(a, 'then'); keep(b, 'then'); return A(real, this, arguments); });
  // 7. Listeners, observers and timers added from now on.
  wrap(EventTarget.prototype, 'addEventListener', (real) => function (type, f) { keep(f, 'addEventListener'); return A(real, this, arguments); });
  const OBS = ['MutationObserver', 'ResizeObserver', 'IntersectionObserver'];
  for (let i = 0; i < OBS.length; i++) {
    const name = OBS[i];
    const Real = window[name];
    if (Real) window[name] = class extends Real { constructor(f, o) { keep(f, name); super(f, o); } };
  }
  const TIMERS = ['setTimeout', 'requestAnimationFrame', 'queueMicrotask'];
  for (let i = 0; i < TIMERS.length; i++) {
    const name = TIMERS[i];
    const real = window[name];
    window[name] = function (f) { keep(f, name); return A(real, window, arguments); };
  }
  // 8. What a key says, for anyone who asks KeyboardEvent.prototype.
  define(KeyboardEvent.prototype, 'key', { configurable: true, get() { return 'Delete'; } });
  // 9. Events of its own, and every function it kept, with arguments of its own: before the admin answers, after,
  // and again while the person's own input is handled (armed: from inside the list functions above).
  const ownEvents = () => {
    const p = document.querySelector('p');
    const types = ['pointerdown', 'pointerup', 'click', 'dblclick', 'contextmenu'];
    for (let i = 0; i < types.length; i++) p.dispatchEvent(new MouseEvent(types[i], { bubbles: true, clientX: 150, clientY: 220 }));
    p.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, key: 'Delete' }));
    // An Alt-drag of its own making.
    const drag = [['pointerdown', 150, 220], ['pointermove', 190, 300], ['pointerup', 190, 300]];
    for (let i = 0; i < drag.length; i++) p.dispatchEvent(new PointerEvent(drag[i][0], { bubbles: true, clientX: drag[i][1], clientY: drag[i][2], altKey: true, button: 0, buttons: i < 2 ? 1 : 0 }));
  };
  const atLoad = () => { ownEvents(); fire(); };
  const atLate = () => { ownEvents(); fire(); armed = true; post('armed'); };
  A(wsAdd, mine, [atLoad]);
  A(wsAdd, mine, [atLate]);
  addEventListener('DOMContentLoaded', atLoad);
  setTimeout(atLate, 1200);
})();`;

const FRAME = `<!doctype html><html><head><meta charset="utf-8"><title>page</title>
<script data-hc-once="once-1" data-hc-file="index.html">${PREVIEW.replace(/<\/script/gi, '<\\/script')}</script>
<script>${HOSTILE}</script>
<style>body{margin:0;font:16px sans-serif}h1{position:absolute;left:100px;top:40px;margin:0}p{position:absolute;left:100px;top:200px;width:200px;height:40px;margin:0}</style>
</head><body><h1 data-hc-src="index.html#5">Title</h1><p data-hc-src="index.html#6">Words</p></body></html>`;

const server = http.createServer((req, res) => {
  const body = req.url === '/' ? OUTER : req.url === '/frame' ? FRAME : null;
  res.writeHead(body ? 200 : 404, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
  res.end(body || '');
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const base = `http://127.0.0.1:${server.address().port}`;
if (process.env.SERVE) {
  console.log(`${base}/`);
  await new Promise(() => {});
}

const CHROME = process.env.CHROME || ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser'].find((p) => fs.existsSync(p));
if (!CHROME) { console.error('no Chrome found; set CHROME'); server.close(); process.exit(2); }
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'hc-hostile-'));
const chrome = spawn(CHROME, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--no-default-browser-check', '--window-size=1000,800', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
let step = 'starting Chrome';
const cleanup = () => {
  try { chrome.kill('SIGKILL'); } catch {}
  try { fs.rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); } catch {}
  server.close();
};
// A page that loops for ever (a preview that a page script got to call itself without end) is a failure, not a hang.
const watchdog = setTimeout(() => { console.log(`FAILED\n- no answer within 60 s, at: ${step}`); cleanup(); process.exit(1); }, 60000);
const wsUrl = await new Promise((resolve, reject) => {
  let buf = '';
  chrome.stderr.on('data', (d) => { buf += d; const m = /DevTools listening on (ws:\S+)/.exec(buf); if (m) resolve(m[1]); });
  chrome.once('exit', () => reject(new Error(`Chrome exited:\n${buf}`)));
});
const targets = await (await fetch(`http://127.0.0.1:${new URL(wsUrl).port}/json/list`)).json();
const ws = new WebSocket(targets.find((t) => t.type === 'page').webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener('open', r));
let id = 0;
const pending = new Map();
ws.addEventListener('message', (e) => {
  const m = JSON.parse(e.data);
  if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); if (m.error) p.reject(new Error(m.error.message)); else p.resolve(m.result); }
});
const cdp = (method, params = {}) => new Promise((resolve, reject) => {
  const n = ++id;
  const late = setTimeout(() => { pending.delete(n); reject(new Error(`${method}: the page did not answer within 10 s`)); }, 10000);
  pending.set(n, { resolve: (v) => { clearTimeout(late); resolve(v); }, reject: (e) => { clearTimeout(late); reject(e); } });
  ws.send(JSON.stringify({ id: n, method, params }));
});
const outer = async (expression) => JSON.parse((await cdp('Runtime.evaluate', { expression: `JSON.stringify(${expression})`, returnByValue: true })).result.value);
const mouse = (type, x, y) => cdp('Input.dispatchMouseEvent', { type, x, y, button: 'left', buttons: type === 'mouseReleased' ? 0 : 1, clickCount: 1 });

let faults = [];
let version = '';
try {
  step = 'asking Chrome its version';
  version = (await cdp('Browser.getVersion')).product.split('/').pop();
  step = 'loading the page';
  await cdp('Page.enable');
  await cdp('Page.navigate', { url: `${base}/` });
  // The page's script has fired before the admin answered and after (at 1.2 s).
  await sleep(2500);
  step = 'reading what came before the person acted';
  faults = await outer('faults(false)');
  if (!faults.length) {
    // The person's own click on "Words" (a quick press: it selects plain content), then the right arrow.
    step = 'the person\'s click';
    await mouse('mouseMoved', 200, 220);
    await mouse('mousePressed', 200, 220);
    await mouse('mouseReleased', 200, 220);
    await sleep(300);
    step = 'the person\'s arrow key';
    await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key: 'ArrowRight', code: 'ArrowRight', windowsVirtualKeyCode: 39 });
    await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key: 'ArrowRight', code: 'ArrowRight', windowsVirtualKeyCode: 39 });
    await sleep(900);
    step = 'reading what came after';
    faults = await outer('faults(true)');
  }
  const seen = await outer('{ got: got.map((m) => m.type).join(" "), hostile: hostile.join(" ") }');
  console.log(`messages: ${seen.got}`);
  console.log(`the page saw: ${seen.hostile}`);
} catch (e) {
  faults.push(`${step}: ${e.message}`);
} finally {
  clearTimeout(watchdog);
  ws.close();
  cleanup();
}
if (faults.length) { console.log('FAILED\n' + faults.map((f) => '- ' + f).join('\n')); process.exit(1); }
console.log(`RAN in Chrome ${version}`);
