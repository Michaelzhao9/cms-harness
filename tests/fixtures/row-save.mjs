// Opens a back-office row page in headless Chrome, types into one field as a person does, saves with the page's own
// button, and prints the address the browser lands on and the notes its page says. The page is at the address the
// server knows itself by (its origin check holds the browser to it); `served` takes each request, as the browser's
// proxy. Node 22, no packages; needs Chrome or Chromium (CHROME=/path if it is not in the usual place). Exits 2
// when there is no Chrome.
//
//   node tests/fixtures/row-save.mjs <page url> <served origin> <cookie name=value> <field id> <text>
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';

const [url, served, cookie, field, text] = process.argv.slice(2);
const CHROME = process.env.CHROME || ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser'].find((p) => fs.existsSync(p));
if (!CHROME) { console.log('no Chrome'); process.exit(2); }

const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'row-save-chrome-'));
const chrome = spawn(CHROME, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--no-default-browser-check', `--proxy-server=${served}`, '--proxy-bypass-list=<-loopback>', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
const done = (code) => { chrome.kill(); setTimeout(() => { fs.rmSync(profile, { recursive: true, force: true }); process.exit(code); }, 500); };
setTimeout(() => { console.log('timed out'); done(1); }, 60_000);
try {
  const ws = await new Promise((resolve, reject) => {
    let buf = '';
    chrome.stderr.on('data', (d) => { buf += d; const m = /DevTools listening on (ws:\S+)/.exec(buf); if (m) resolve(m[1]); });
    chrome.once('exit', () => reject(new Error(`Chrome exited:\n${buf}`)));
  });
  const pages = await (await fetch(`http://127.0.0.1:${new URL(ws).port}/json/list`)).json();
  const sock = new WebSocket(pages.find((t) => t.type === 'page').webSocketDebuggerUrl);
  await new Promise((r) => sock.addEventListener('open', r));
  let id = 0;
  const waiting = new Map();
  const loads = [];
  sock.addEventListener('message', (e) => {
    const m = JSON.parse(e.data);
    if (m.id && waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); }
    if (m.method === 'Page.loadEventFired') loads.shift()?.();
  });
  const send = (method, params = {}) => new Promise((r) => { const n = ++id; waiting.set(n, r); sock.send(JSON.stringify({ id: n, method, params })); });
  const loaded = () => new Promise((r) => loads.push(r));
  const run = async (expression) => {
    const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (r.result?.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails));
    return r.result?.result?.value;
  };
  await send('Page.enable');
  const [name, ...value] = cookie.split('=');
  await send('Network.setCookie', { name, value: value.join('='), url });
  let page = loaded();
  await send('Page.navigate', { url });
  await page;
  await run(`(() => { const el = document.getElementById(${JSON.stringify(field)}); el.focus(); el.select(); })()`);
  await send('Input.insertText', { text });
  page = loaded();
  await run(`document.querySelector('form.fields button[type=submit]').click()`);
  await page;
  console.log(await run(`location.pathname + location.search + ' ' + [...document.querySelectorAll('.note')].map((n) => n.textContent).join(' ')`));
  done(0);
} catch (e) {
  console.log(String(e));
  done(1);
}
