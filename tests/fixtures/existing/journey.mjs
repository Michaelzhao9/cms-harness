// Shared by every site's record.mjs (which writes journey.json by driving the original back end) and by
// check.mjs (which replays journey.json against any server and compares). Node 22, no packages.
//
// journey.json
//   { "site", "original": { how the original back end is started for a test }, "steps": [step...] }
//   step = { "name", "request": { method, path, headers, body | bodyBase64 },
//            "response": { status, headers, json | html | text | sha256 | empty } }
//        | { "name", "stream": "open", "as", "request", "response": { status, headers } }
//        | { "name", "stream": "next", "from", "event": { event, id, data } }
//        | { "name", "stream": "close", "from" }
//
// Strings in a journey may hold placeholders:
//   ${name}          a value captured earlier (${origin} is the server's base URL, ${host} its host:port)
//   {{name:regex}}   a volatile part: whatever matches regex, captured under name for later steps
//   {{:regex}}       a volatile part, not captured
// In JSON bodies a volatile non-string value is an object:
//   {"$capture": "name", "type": "number"}   any value of that type, captured
//   {"$eq": "name"}                           equal to the value captured under name
//   {"$type": "number"}                       any value of that type
//
// Comparison is strict: the status, every named header, and the whole body. JSON objects must have exactly
// the same keys, arrays the same length. "html" is the page reduced to its text, links, forms, fields,
// images, stylesheets and scripts, in order (markup and whitespace are not compared). Only placeholders
// are lenient. Content-Type compares the media type and charset (what a browser uses); Set-Cookie compares
// each cookie's name, value and attributes in any order; Location compares relative to the origin.

import fs from 'node:fs';
import os from 'node:os';
import net from 'node:net';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawn } from 'node:child_process';

// node:sqlite is still flagged experimental in Node 22; its one-line warning is noise here.
const emitWarning = process.emitWarning;
process.emitWarning = (w, ...rest) => (/SQLite/.test(String(w)) ? undefined : emitWarning.call(process, w, ...rest));

// ---------------------------------------------------------------- placeholders
function parseTemplate(str) {
  // -> [{lit}|{name, re}|{ref}]
  const parts = [];
  let i = 0, lit = '';
  while (i < str.length) {
    if (str.startsWith('{{', i)) {
      let j = i + 2, depth = 0;
      for (; j < str.length; j++) {
        const c = str[j];
        if (c === '\\') { j++; continue; }
        if (c === '{') depth++;
        else if (c === '}') { if (depth) depth--; else if (str[j + 1] === '}') break; }
      }
      if (j >= str.length) throw new Error(`unclosed {{ in ${str}`);
      const body = str.slice(i + 2, j), colon = body.indexOf(':');
      if (lit) parts.push({ lit }); lit = '';
      parts.push({ name: body.slice(0, colon), re: body.slice(colon + 1) });
      i = j + 2;
    } else if (str.startsWith('${', i)) {
      const j = str.indexOf('}', i);
      if (lit) parts.push({ lit }); lit = '';
      parts.push({ ref: str.slice(i + 2, j) });
      i = j + 1;
    } else lit += str[i++];
  }
  if (lit) parts.push({ lit });
  return parts;
}
const reEscape = (s) => s.replace(/[.*+?^${}()|[\]\\\/]/g, '\\$&');
function varValue(vars, name) {
  if (!(name in vars)) throw new Error(`\${${name}} was never captured`);
  return String(vars[name]);
}
export function subst(str, vars) {
  return parseTemplate(str).map((p) => (p.ref ? varValue(vars, p.ref) : p.lit ?? `{{${p.name}:${p.re}}}`)).join('');
}
// Full match of actual against a template; on success stores captures into vars.
export function matchString(template, actual, vars) {
  const parts = parseTemplate(template), names = [];
  const src = parts.map((p) => {
    if (p.lit !== undefined) return reEscape(p.lit);
    if (p.ref) return reEscape(varValue(vars, p.ref));
    names.push(p.name); return `(${p.re})`;
  }).join('');
  const m = new RegExp(`^${src}$`, 's').exec(actual);
  if (!m) return false;
  names.forEach((n, k) => { if (n) vars[n] = m[k + 1]; });
  return true;
}

// ---------------------------------------------------------------- comparison
const typeOf = (v) => (v === null ? 'null' : Array.isArray(v) ? 'array' : typeof v);
const isMarker = (v) => v && typeof v === 'object' && !Array.isArray(v) && Object.keys(v).some((k) => k.startsWith('$'));
export function compareJson(exp, act, vars, at, errors) {
  if (isMarker(exp)) {
    if ('$eq' in exp) { if (JSON.stringify(act) !== JSON.stringify(vars[exp.$eq])) errors.push(`${at}: want \${${exp.$eq}} = ${JSON.stringify(vars[exp.$eq])}, got ${JSON.stringify(act)}`); return; }
    const t = exp.type ?? exp.$type;
    if (t && typeOf(act) !== t) { errors.push(`${at}: want any ${t}, got ${JSON.stringify(act)}`); return; }
    if (exp.$capture) vars[exp.$capture] = act;
    return;
  }
  if (typeof exp === 'string') {
    if (typeof act !== 'string' || !matchString(exp, act, vars)) errors.push(`${at}: want ${JSON.stringify(exp)}, got ${JSON.stringify(act)}`);
    return;
  }
  if (typeOf(exp) !== typeOf(act)) { errors.push(`${at}: want ${typeOf(exp)} ${JSON.stringify(exp)}, got ${JSON.stringify(act)}`); return; }
  if (Array.isArray(exp)) {
    if (exp.length !== act.length) errors.push(`${at}: want ${exp.length} items, got ${act.length}`);
    exp.forEach((e, i) => i < act.length && compareJson(e, act[i], vars, `${at}[${i}]`, errors));
  } else if (exp && typeof exp === 'object') {
    const ek = Object.keys(exp), ak = Object.keys(act);
    const missing = ek.filter((k) => !(k in act)), extra = ak.filter((k) => !(k in exp));
    if (missing.length) errors.push(`${at}: missing keys ${missing.join(', ')}`);
    if (extra.length) errors.push(`${at}: unexpected keys ${extra.join(', ')}`);
    for (const k of ek) if (k in act) compareJson(exp[k], act[k], vars, `${at}.${k}`, errors);
  } else if (exp !== act) errors.push(`${at}: want ${JSON.stringify(exp)}, got ${JSON.stringify(act)}`);
}

const ENTITIES = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: ' ' };
const decode = (s) => s.replace(/&(#x[0-9a-f]+|#\d+|[a-z]+);/gi, (m, e) =>
  e[0] === '#' ? String.fromCodePoint(e[1] === 'x' || e[1] === 'X' ? parseInt(e.slice(2), 16) : Number(e.slice(1))) : ENTITIES[e.toLowerCase()] ?? m);
const KEEP = {
  a: ['href'], form: ['method', 'action', 'enctype'], input: ['type', 'name', 'value', 'checked', 'disabled'],
  select: ['name'], option: ['value', 'selected'], textarea: ['name'], button: ['type', 'name', 'value'],
  img: ['src', 'alt'], link: ['rel', 'href'], script: ['src', 'type'],
};
const BLOCK = /^(p|div|li|tr|td|th|h[1-6]|br|hr|section|article|header|footer|nav|main|aside|ul|ol|dl|dt|dd|table|thead|tbody|label|title|figure|figcaption|address|blockquote|pre|fieldset|legend)$/;
// A page reduced to what a person or a script on it can see and use, in document order; text is split at
// block elements.
export function htmlTokens(html) {
  const out = [];
  let text = '';
  const flush = () => { const t = decode(text).replace(/\s+/g, ' ').trim(); if (t) out.push(t); text = ''; };
  const src = html.replace(/<!--[\s\S]*?-->/g, '').replace(/<![^>]*>/g, '').replace(/<(script|style)\b([^>]*)>[\s\S]*?<\/\1\s*>/gi, (m, tag, attrs) => `<${tag}${attrs}>`);
  const tagRe = /<\/?([a-zA-Z][a-zA-Z0-9-]*)([^>]*)>/g;
  let last = 0, m;
  while ((m = tagRe.exec(src))) {
    text += src.slice(last, m.index); last = tagRe.lastIndex;
    const tag = m[1].toLowerCase();
    if (BLOCK.test(tag)) flush();
    if (m[0][1] === '/' || !KEEP[tag]) continue;
    flush();
    const attrs = {};
    for (const a of m[2].matchAll(/([^\s=\/>]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?/g)) attrs[a[1].toLowerCase()] = decode(a[2] ?? a[3] ?? a[4] ?? '');
    if (tag === 'input' && attrs.type === 'password') delete attrs.value;
    if (tag === 'form' && attrs.method) attrs.method = attrs.method.toLowerCase();
    const shown = KEEP[tag].filter((k) => k in attrs).map((k) => (attrs[k] === '' && /^(checked|disabled|selected)$/.test(k) ? k : `${k}=${attrs[k]}`));
    out.push(`[${[tag, ...shown].join(' ')}]`);
  }
  text += src.slice(last); flush();
  return out;
}

function parseCookie(s) {
  const [pair, ...rest] = s.split(';');
  const eq = pair.indexOf('=');
  const attrs = {};
  for (const a of rest) { const i = a.indexOf('='); const k = (i < 0 ? a : a.slice(0, i)).trim().toLowerCase(); if (k) attrs[k] = i < 0 ? '' : a.slice(i + 1).trim(); }
  return { name: pair.slice(0, eq).trim(), value: pair.slice(eq + 1).trim(), attrs };
}
const mediaType = (ct) => { const [type, ...ps] = (ct || '').split(';'); const charset = ps.map((p) => p.trim().split('=')).find(([k]) => k.toLowerCase() === 'charset')?.[1]; return { type: type.trim().toLowerCase(), charset: charset?.replace(/"/g, '').toLowerCase() }; };

function compareHeaders(expected, res, vars, errors) {
  for (const [name, want] of Object.entries(expected || {})) {
    if (name === 'set-cookie') {
      const got = res.headers.getSetCookie().map(parseCookie);
      if (got.length !== want.length) errors.push(`set-cookie: want ${want.length} cookies, got ${got.length} (${got.map((c) => c.name).join(', ')})`);
      for (const w of want.map(parseCookie)) {
        const g = got.find((c) => c.name === w.name);
        if (!g) { errors.push(`set-cookie ${w.name}: missing`); continue; }
        if (!matchString(w.value, g.value, vars)) errors.push(`set-cookie ${w.name}: want value ${w.value}, got ${g.value}`);
        const wk = Object.keys(w.attrs).sort().join(','), gk = Object.keys(g.attrs).sort().join(',');
        if (wk !== gk) errors.push(`set-cookie ${w.name}: want attributes ${wk}, got ${gk}`);
        else for (const k of Object.keys(w.attrs)) if (!matchString(w.attrs[k], g.attrs[k], vars)) errors.push(`set-cookie ${w.name}: want ${k}=${w.attrs[k]}, got ${g.attrs[k]}`);
      }
      continue;
    }
    const got = res.headers.get(name);
    if (want === null) { if (got !== null) errors.push(`${name}: want absent, got ${got}`); continue; }
    if (got === null) { errors.push(`${name}: missing (want ${want})`); continue; }
    if (name === 'content-type') {
      const w = mediaType(want), g = mediaType(got);
      if (w.type !== g.type || (w.charset && w.charset !== g.charset)) errors.push(`content-type: want ${want}, got ${got}`);
      continue;
    }
    let w = want, g = got;
    if (name === 'location') {
      const origin = vars.origin;
      if (g.startsWith(origin)) g = g.slice(origin.length) || '/';
      if (w.startsWith('${origin}')) w = w.slice('${origin}'.length) || '/';
    }
    if (!matchString(w, g, vars)) errors.push(`${name}: want ${want}, got ${got}`);
  }
}

export function compareBody(expected, bytes, res, vars, errors) {
  const text = () => bytes.toString('utf8');
  if ('empty' in expected) { if (bytes.length) errors.push(`body: want empty, got ${bytes.length} bytes`); return; }
  if ('sha256' in expected) {
    const got = crypto.createHash('sha256').update(bytes).digest('hex');
    if (got !== expected.sha256) errors.push(`body: want sha256 ${expected.sha256}, got ${got} (${bytes.length} bytes)`);
    return;
  }
  if ('text' in expected) { if (!matchString(expected.text, text(), vars)) errors.push(`body: want ${JSON.stringify(expected.text).slice(0, 300)}, got ${JSON.stringify(text()).slice(0, 300)}`); return; }
  if ('html' in expected) {
    const got = htmlTokens(text()), want = expected.html;
    for (let i = 0; i < Math.max(want.length, got.length); i++) {
      if (i >= want.length) { errors.push(`html[${i}]: unexpected ${JSON.stringify(got[i])}`); break; }
      if (i >= got.length) { errors.push(`html[${i}]: missing ${JSON.stringify(want[i])}`); break; }
      if (!matchString(want[i], got[i], vars)) { errors.push(`html[${i}]: want ${JSON.stringify(want[i])}, got ${JSON.stringify(got[i])}`); break; }
    }
    return;
  }
  if ('json' in expected) {
    let act;
    try { act = JSON.parse(text()); } catch { errors.push(`body: want JSON, got ${JSON.stringify(text().slice(0, 200))}`); return; }
    compareJson(expected.json, act, vars, 'body', errors);
  }
}

// ---------------------------------------------------------------- talking to a server
export function buildRequest(req, vars) {
  const headers = Object.fromEntries(Object.entries(req.headers || {}).map(([k, v]) => [k, subst(v, vars)]));
  const body = req.bodyBase64 !== undefined ? Buffer.from(req.bodyBase64, 'base64') : req.body !== undefined ? subst(req.body, vars) : undefined;
  return { url: vars.origin + subst(req.path, vars), init: { method: req.method, headers, body, redirect: 'manual' } };
}

export function parseEvents(onEvent) {
  let buf = '';
  return (chunk) => {
    buf += chunk;
    let i;
    while ((i = buf.search(/\r?\n\r?\n/)) !== -1) {
      const block = buf.slice(0, i); buf = buf.slice(i).replace(/^\r?\n\r?\n/, '');
      const ev = {}; const data = [];
      for (const line of block.split(/\r?\n/)) {
        if (!line || line.startsWith(':')) continue;
        const c = line.indexOf(':'); const k = c < 0 ? line : line.slice(0, c); const v = c < 0 ? '' : line.slice(c + 1).replace(/^ /, '');
        if (k === 'data') data.push(v); else if (k === 'event' || k === 'id') ev[k] = v;
      }
      if (!data.length) continue;
      const raw = data.join('\n');
      try { ev.data = JSON.parse(raw); } catch { ev.data = raw; }
      onEvent({ event: ev.event ?? 'message', ...('id' in ev && { id: ev.id }), data: ev.data });
    }
  };
}
export async function openStream(res) {
  const queue = [], waiters = [];
  const feed = parseEvents((ev) => (waiters.length ? waiters.shift()(ev) : queue.push(ev)));
  const reader = res.body.getReader(); const dec = new TextDecoder();
  (async () => { try { for (;;) { const { done, value } = await reader.read(); if (done) break; feed(dec.decode(value, { stream: true })); } } catch {} })();
  return {
    next: (ms = 5000) => queue.length ? Promise.resolve(queue.shift()) : new Promise((resolve) => {
      const t = setTimeout(() => { waiters.splice(waiters.indexOf(w), 1); resolve(null); }, ms);
      const w = (ev) => { clearTimeout(t); resolve(ev); }; waiters.push(w);
    }),
    close: () => reader.cancel().catch(() => {}),
  };
}

// ---------------------------------------------------------------- replay (check.mjs)
export async function replay(journey, base, log = console.log) {
  const vars = { origin: base, host: new URL(base).host };
  const streams = {};
  let failed = 0;
  for (const [n, step] of journey.steps.entries()) {
    const errors = [];
    const label = `${String(n + 1).padStart(3)} ${step.request ? `${step.request.method} ${step.request.path}` : `stream ${step.stream} ${step.from ?? step.as}`}`;
    try {
      if (step.stream === 'next') {
        const ev = await streams[step.from]?.next();
        if (!ev) errors.push('no event arrived within 5 s');
        else compareJson(step.event, ev, vars, 'event', errors);
      } else if (step.stream === 'close') {
        await streams[step.from]?.close();
      } else {
        const { url, init } = buildRequest(step.request, vars);
        const ctl = new AbortController();
        const timer = setTimeout(() => ctl.abort(), 15000);
        const res = await fetch(url, { ...init, signal: ctl.signal });
        if (res.status !== step.response.status) errors.push(`status: want ${step.response.status}, got ${res.status}`);
        compareHeaders(step.response.headers, res, vars, errors);
        if (step.stream === 'open') { clearTimeout(timer); streams[step.as] = await openStream(res); }
        else { const bytes = Buffer.from(await res.arrayBuffer()); clearTimeout(timer); compareBody(step.response, bytes, res, vars, errors); }
      }
    } catch (e) { errors.push(`error: ${e.message}`); }
    if (errors.length) failed++;
    log(`${errors.length ? 'FAIL' : '  ok'} ${label}  ${step.name}${errors.map((e) => `\n         ${e}`).join('')}`);
  }
  for (const s of Object.values(streams)) await s.close();
  return failed;
}

// ---------------------------------------------------------------- the original back end, on a fresh database
export async function freePort() {
  const s = net.createServer();
  await new Promise((r) => s.listen(0, '127.0.0.1', r));
  const { port } = s.address();
  await new Promise((r) => s.close(r));
  return port;
}
// original.server, if given, is the back end's path relative to this folder (default: <siteDir>/back/server.mjs);
// a site without original.database has no database.
export async function startOriginal(siteDir, original) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), `existing-${path.basename(siteDir)}-`));
  const fill = (s) => s.replaceAll('{tmp}', tmp).replaceAll('{site}', siteDir);
  if (original.database) {
    const { DatabaseSync } = await import('node:sqlite');
    const db = new DatabaseSync(fill(original.database));
    db.exec(fs.readFileSync(path.join(siteDir, 'db/schema.sql'), 'utf8'));
    db.exec(fs.readFileSync(path.join(siteDir, 'db/seed.sql'), 'utf8'));
    db.close();
  }
  for (const [from, to] of Object.entries(original.copy || {})) fs.cpSync(path.join(siteDir, from), fill(to), { recursive: true });
  const port = await freePort();
  const env = { ...process.env, NODE_NO_WARNINGS: '1', ...Object.fromEntries(Object.entries(original.env).map(([k, v]) => [k, fill(v)])), PORT: String(port) };
  const script = original.server ? path.join(import.meta.dirname, original.server) : path.join(siteDir, 'back/server.mjs');
  const child = spawn(process.execPath, [script], { env, stdio: ['ignore', 'pipe', 'pipe'] });
  let logs = '';
  child.stdout.on('data', (d) => (logs += d)); child.stderr.on('data', (d) => (logs += d));
  const base = `http://127.0.0.1:${port}`;
  const stop = () => new Promise((r) => { if (child.exitCode !== null) return r(); child.once('exit', r); child.kill('SIGTERM'); setTimeout(() => child.kill('SIGKILL'), 3000).unref(); })
    .then(() => fs.rmSync(tmp, { recursive: true, force: true }));
  for (let i = 0; ; i++) {
    if (child.exitCode !== null) throw new Error(`back end exited:\n${logs}`);
    try { await fetch(base + (original.ready || '/')); break; } catch {}
    if (i > 100) { await stop(); throw new Error(`back end did not start:\n${logs}`); }
    await new Promise((r) => setTimeout(r, 100));
  }
  return { base, tmp, stop, logs: () => logs };
}

// ---------------------------------------------------------------- recording (record.mjs)
// A recorded step is written from the actual response; what the step definition marks as volatile
// becomes a placeholder. Definition fields:
//   name, method, path, headers, json | form | body | multipart, as ('json'|'html'|'text'|'sha256'),
//   keep: [header names to record], vol: [string templates], paths: { 'a.*.b': 'name:regex' | ':regex' | '=name' },
//   stream: 'open' | 'next' | 'close', as / from (stream name)
//   pause: ms (recording only: wait, so that timestamps of the steps around it differ; not written out)
const BOUNDARY = '----WebKitFormBoundaryq7Rk2mNcP0aXv3Lw';
function encodeForm(obj) {
  // Values may hold ${name}; those are substituted later, raw, so they are not percent-encoded.
  return Object.entries(obj).map(([k, v]) => `${encodeURIComponent(k)}=${parseTemplate(String(v)).map((p) => (p.ref ? `\${${p.ref}}` : encodeURIComponent(p.lit))).join('')}`).join('&');
}
function multipartBody(parts) {
  const chunks = [];
  for (const p of parts) {
    chunks.push(Buffer.from(`--${BOUNDARY}\r\nContent-Disposition: form-data; name="${p.name}"${p.filename !== undefined ? `; filename="${p.filename}"` : ''}\r\n${p.type ? `Content-Type: ${p.type}\r\n` : ''}\r\n`));
    chunks.push(Buffer.isBuffer(p.value) ? p.value : Buffer.from(String(p.value))); chunks.push(Buffer.from('\r\n'));
  }
  chunks.push(Buffer.from(`--${BOUNDARY}--\r\n`));
  return Buffer.concat(chunks);
}
function journeyRequest(def) {
  const headers = { ...(def.headers || {}) };
  const req = { method: def.method || 'GET', path: def.path, headers };
  if (def.json !== undefined) { headers['content-type'] ??= 'application/json'; req.body = JSON.stringify(def.json); }
  else if (def.form !== undefined) { headers['content-type'] ??= 'application/x-www-form-urlencoded'; req.body = encodeForm(def.form); }
  else if (def.multipart) { headers['content-type'] = `multipart/form-data; boundary=${BOUNDARY}`; req.bodyBase64 = multipartBody(def.multipart).toString('base64'); }
  else if (def.body !== undefined) req.body = def.body;
  return req;
}
// Turn one actual string into a template: volatile parts by the definition's templates, then known values.
function templatize(actual, def, vars) {
  if (actual.includes('{{') || actual.includes('${')) throw new Error(`data contains placeholder syntax: ${actual}`);
  let segs = [{ lit: actual }];
  for (const tpl of def.vol || []) {
    const parts = parseTemplate(tpl);
    const src = parts.map((p) => (p.lit !== undefined ? `(${reEscape(p.lit)})` : p.ref ? `(${reEscape(varValue(vars, p.ref))})` : `(${p.re})`)).join('');
    const re = new RegExp(src, 'g');
    segs = segs.flatMap((s) => {
      if (s.lit === undefined) return [s];
      const outSegs = []; let last = 0, m;
      while ((m = re.exec(s.lit))) {
        if (!m[0]) { re.lastIndex++; continue; }
        outSegs.push({ lit: s.lit.slice(last, m.index) });
        parts.forEach((p, k) => {
          if (p.lit !== undefined) outSegs.push({ lit: m[k + 1] });
          else if (p.ref) outSegs.push({ raw: `\${${p.ref}}` });
          else { outSegs.push({ raw: `{{${p.name}:${p.re}}}` }); if (p.name) vars[p.name] = m[k + 1]; }
        });
        last = re.lastIndex;
      }
      outSegs.push({ lit: s.lit.slice(last) });
      return outSegs;
    });
  }
  const known = Object.entries(vars).filter(([k, v]) => typeof v === 'string' && v.length >= 8).sort((a, b) => b[1].length - a[1].length);
  return segs.map((s) => {
    if (s.raw) return s.raw;
    let t = s.lit;
    for (const [k, v] of known) t = t.split(v).join(`\${${k}}`);
    return t;
  }).join('');
}
function applyPaths(value, rules, vars) {
  const walk = (v, keys, rule) => {
    if (!keys.length) {
      if (rule.startsWith('=')) {
        const name = rule.slice(1);
        if (JSON.stringify(v) !== JSON.stringify(vars[name])) throw new Error(`path rule =${name}: ${JSON.stringify(v)} is not ${JSON.stringify(vars[name])}`);
        return { $eq: name };
      }
      const c = rule.indexOf(':'), name = rule.slice(0, c), re = rule.slice(c + 1);
      if (!new RegExp(`^(?:${re})$`).test(String(v))) throw new Error(`path rule ${rule}: ${JSON.stringify(v)} does not match`);
      if (name) vars[name] = v;
      return typeof v === 'string' ? { $template: `{{${rule}}}` } : name ? { $capture: name, type: typeOf(v) } : { $type: typeOf(v) };
    }
    const [k, ...rest] = keys;
    if (v === null || typeof v !== 'object') throw new Error(`path ${k} not found`);
    if (k === '*') { for (const kk of Object.keys(v)) v[kk] = walk(v[kk], rest, rule); }
    else { if (!(k in v)) throw new Error(`path ${k} not found`); v[k] = walk(v[k], rest, rule); }
    return v;
  };
  for (const [p, rule] of Object.entries(rules || {})) value = walk(value, p === '' ? [] : p.split('.'), rule);
  return value;
}
function templatizeJson(v, def, vars) {
  if (typeof v === 'string') return templatize(v, def, vars);
  if (Array.isArray(v)) return v.map((x) => templatizeJson(x, def, vars));
  if (v && typeof v === 'object') {
    if (v.$template) return v.$template;
    if (isMarker(v)) return v;
    return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, templatizeJson(x, def, vars)]));
  }
  return v;
}

// opts.site names the site (default: the folder's name); opts.before are steps written ahead of the recorded ones.
export async function record(siteDir, original, defs, opts = {}) {
  const server = await startOriginal(siteDir, original);
  const vars = { origin: server.base, host: new URL(server.base).host };
  const streams = {};
  const steps = [...(opts.before || [])];
  try {
    for (const def of defs) {
      if (def.pause) { await new Promise((r) => setTimeout(r, def.pause)); continue; }
      if (def.stream === 'next') {
        const ev = await streams[def.from].next();
        if (!ev) throw new Error(`${def.name}: no event`);
        steps.push({ name: def.name, stream: 'next', from: def.from, event: templatizeJson(applyPaths(ev, def.paths, vars), def, vars) });
        continue;
      }
      if (def.stream === 'close') { await streams[def.from].close(); steps.push({ name: def.name, stream: 'close', from: def.from }); continue; }
      const request = journeyRequest(def);
      const { url, init } = buildRequest(request, vars);
      const res = await fetch(url, init);
      const response = { status: res.status, headers: {} };
      const names = [...new Set(['content-type', 'location', 'set-cookie', ...(def.keep || [])])];
      for (const name of names) {
        if (name === 'set-cookie') { const c = res.headers.getSetCookie(); if (c.length) response.headers['set-cookie'] = c.map((x) => templatize(x, def, vars)); continue; }
        const v = res.headers.get(name);
        if (v !== null) response.headers[name] = templatize(v, def, vars);
        else if ((def.keep || []).includes(name)) response.headers[name] = null;
      }
      if (def.stream === 'open') {
        streams[def.as] = await openStream(res);
        steps.push({ name: def.name, stream: 'open', as: def.as, request, response });
        continue;
      }
      const bytes = Buffer.from(await res.arrayBuffer());
      const ct = mediaType(res.headers.get('content-type')).type;
      const as = def.as || (!bytes.length ? 'empty' : ct.includes('json') ? 'json' : ct === 'text/html' ? 'html' : /^text\/(plain|xml|csv)$|xml$/.test(ct) ? 'text' : 'sha256');
      if (as === 'empty') response.empty = true;
      else if (as === 'sha256') response.sha256 = crypto.createHash('sha256').update(bytes).digest('hex');
      else if (as === 'text') response.text = templatize(bytes.toString('utf8'), def, vars);
      else if (as === 'html') response.html = htmlTokens(bytes.toString('utf8')).map((t) => templatize(t, def, vars));
      else response.json = templatizeJson(applyPaths(JSON.parse(bytes.toString('utf8')), def.paths, vars), def, vars);
      if (def.expect !== undefined && def.expect !== res.status) throw new Error(`${def.name}: expected status ${def.expect}, got ${res.status}\n${bytes.toString('utf8').slice(0, 500)}`);
      steps.push({ name: def.name, request, response });
    }
  } catch (e) {
    console.error(server.logs());
    throw e;
  } finally {
    for (const s of Object.values(streams)) await s.close();
    await server.stop();
  }
  const journey = { site: opts.site || path.basename(siteDir), original, steps };
  fs.writeFileSync(path.join(siteDir, 'journey.json'), JSON.stringify(journey, null, 2) + '\n');
  // Prove the recording replays against a second fresh start before calling it done.
  const again = await startOriginal(siteDir, original);
  try {
    const failed = await replay(journey, again.base, () => {});
    if (failed) throw new Error(`the new journey.json does not replay: ${failed} steps fail (run check.mjs)`);
  } finally { await again.stop(); }
  if (!opts.quiet) console.log(`${journey.site}: recorded ${steps.length} steps`);
}
