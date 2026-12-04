// Runs each site's browser.json in headless Chrome (DevTools protocol over Node's WebSocket). Node 22,
// no packages; needs Chrome or Chromium (CHROME=/path/to/chrome if it is not in the usual place).
//
//   node tests/fixtures/existing/browser.mjs
//       every site: start the original back end on a fresh database, run browser.json in a fresh profile.
//   BASE=http://127.0.0.1:8080 SITE=notes node tests/fixtures/existing/browser.mjs
//       one site, against a server already running at BASE on a freshly loaded database.
//   EXPORT=<out>: for the export site, the generated folder to use (as in check.mjs).
//
// Stops a site at its first failing step and prints why; exits 1 if anything failed.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { startOriginal, subst } from './journey.mjs';
import { exportDir } from './export/generate.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const SITES = ['shop', 'clinic', 'notes', 'export'];
const { BASE, SITE } = process.env;
if (BASE && !SITE) { console.error('BASE needs SITE (one of: ' + SITES.join(', ') + ')'); process.exit(2); }
const CHROME = process.env.CHROME || ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser'].find((p) => fs.existsSync(p));
if (!CHROME) { console.error('no Chrome found; set CHROME'); process.exit(2); }

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const q = JSON.stringify;

async function launch() {
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'existing-chrome-'));
  const chrome = spawn(CHROME, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--no-default-browser-check', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
  const wsUrl = await new Promise((resolve, reject) => {
    let buf = '';
    chrome.stderr.on('data', (d) => { buf += d; const m = /DevTools listening on (ws:\S+)/.exec(buf); if (m) resolve(m[1]); });
    chrome.once('exit', () => reject(new Error(`Chrome exited:\n${buf}`)));
  });
  const pages = await (await fetch(`http://127.0.0.1:${new URL(wsUrl).port}/json/list`)).json();
  const ws = new WebSocket(pages.find((t) => t.type === 'page').webSocketDebuggerUrl);
  await new Promise((r) => ws.addEventListener('open', r));
  let id = 0;
  const pending = new Map();
  ws.addEventListener('message', (e) => {
    const m = JSON.parse(e.data);
    if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); if (m.error) p.reject(new Error(m.error.message)); else p.resolve(m.result); }
  });
  const send = (method, params = {}) => new Promise((resolve, reject) => { pending.set(++id, { resolve, reject }); ws.send(JSON.stringify({ id, method, params })); });
  await send('Page.enable'); await send('Runtime.enable'); await send('DOM.enable');
  const close = async () => {
    ws.close();
    const gone = new Promise((r) => chrome.once('exit', r));
    chrome.kill('SIGKILL'); await gone;
    // Chrome's helper processes can still be writing the cache for a moment; a leftover temp folder is harmless.
    try { fs.rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); } catch {}
  };
  return { send, close };
}

async function run(siteDir, base) {
  const plan = JSON.parse(fs.readFileSync(path.join(siteDir, 'browser.json'), 'utf8'));
  const { send, close } = await launch();
  const js = async (expression) => {
    const r = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
    return r.result.value;
  };
  // Poll until expr is true (pages navigate and scripts load in between); returns true or the last answer.
  const until = async (expr, ms = 5000) => {
    let last;
    for (const end = Date.now() + ms; Date.now() < end; await sleep(50)) {
      try { last = await js(expr); if (last === true) return true; } catch (e) { last = e.message; }
    }
    return last;
  };
  const found = (sel) => until(`!!document.querySelector(${q(sel)})`).then((r) => (r === true ? null : `no element ${sel}`));
  const vars = { origin: base, host: new URL(base).host };
  const steps = {
    async open(s) { await send('Page.navigate', { url: base + s.path }); return (await until(`location.href !== 'about:blank' && document.readyState === 'complete'`)) === true ? null : 'page did not load'; },
    async click(s) { const e = await found(s.selector); if (e) return e; await js(`document.querySelector(${q(s.selector)}).click()`); await sleep(150); return null; },
    async type(s) { return setValue(s.selector, s.text); },
    async select(s) { return setValue(s.selector, s.value); },
    async upload(s) {
      const e = await found(s.selector); if (e) return e;
      const doc = await send('DOM.getDocument');
      const { nodeId } = await send('DOM.querySelector', { nodeId: doc.root.nodeId, selector: s.selector });
      await send('DOM.setFileInputFiles', { nodeId, files: [path.join(siteDir, s.file)] });
      return null;
    },
    async expect(s) {
      const r = await until(`(() => { const el = document.querySelector(${q(s.selector)}); if (!el) return 'no element'; const t = el.textContent.replace(/\\s+/g, ' '); return t.includes(${q(s.text)}) || 'text is ' + t.trim().slice(0, 200); })()`);
      return r === true ? null : `${s.selector}: ${r}`;
    },
    async expect_url(s) { const r = await until(`new RegExp(${q(s.pattern)}).test(location.pathname + location.search) || location.pathname + location.search`); return r === true ? null : `address is ${r}`; },
    async request(s) {
      const headers = Object.fromEntries(Object.entries(s.headers || {}).map(([k, v]) => [k, subst(v, vars)]));
      if (s.json !== undefined) headers['Content-Type'] = 'application/json';
      const res = await fetch(base + s.path, { method: s.method, headers, body: s.json !== undefined ? JSON.stringify(s.json) : undefined });
      await res.arrayBuffer();
      for (const [name, header] of Object.entries(s.capture || {})) vars[name] = res.headers.get(header);
      return res.status === s.status ? null : `status ${res.status}, want ${s.status}`;
    },
  };
  // As a person typing: the field gets the whole value, then input and change events fire.
  async function setValue(sel, value) {
    const e = await found(sel); if (e) return e;
    const r = await js(`(() => { const el = document.querySelector(${q(sel)}); el.focus();
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value').set.call(el, ${q(value)});
      el.dispatchEvent(new Event('input', { bubbles: true })); el.dispatchEvent(new Event('change', { bubbles: true }));
      return el.value === ${q(value)} || 'value became ' + el.value; })()`);
    return r === true ? null : r;
  }
  let failed = 0;
  try {
    for (const [n, s] of plan.steps.entries()) {
      let err;
      try { err = steps[s.action] ? await steps[s.action](s) : `unknown action ${s.action}`; } catch (e) { err = e.message; }
      const what = s.selector || s.path || s.pattern || '';
      console.log(`${err ? 'FAIL' : '  ok'} ${String(n + 1).padStart(3)} ${s.action} ${what}${s.text ? ` "${s.text}"` : ''}${err ? `\n         ${err}` : ''}`);
      if (err) { failed = 1; break; }
    }
  } finally { await close(); }
  return failed;
}

let failed = 0;
for (const site of SITE ? [SITE] : SITES) {
  const siteDir = site === 'export' ? await exportDir() : path.join(here, site);
  console.log(`\n== ${site}${BASE ? ` at ${BASE}` : ' (original back end)'}`);
  if (BASE) { failed += await run(siteDir, BASE.replace(/\/$/, '')); continue; }
  const journey = JSON.parse(fs.readFileSync(path.join(siteDir, 'journey.json'), 'utf8'));
  const server = await startOriginal(siteDir, journey.original);
  try { failed += await run(siteDir, server.base); } finally { await server.stop(); }
}
console.log(failed ? `\n${failed} failed` : '\nall passed');
process.exit(failed ? 1 : 0);
