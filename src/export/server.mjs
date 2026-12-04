// A reference back end for a system taken out of CMS Harness. Needs Node 22.13 or later and nothing else (no npm):
//
//     node standalone/server.mjs [port]          (port: 8080, or $PORT)
//
// What it does:
// - Serves `site/` as a plain static host would: `/a` is `a.html`, `/a/` is `a/index.html`; an address with no file
//   is answered by the `200.html` of its 端 (or of the site) when there is one, else by `404.html` with 404.
// - Answers the addresses of `back-end/routes.json`, and `/_fn/<name>` and `/<端>/_fn/<name>`, by running the
//   function files under `back-end/` with the host API of `HOST-API.md`: `sql`, `sql.one`, `sql.run`, `sql.many` on
//   `data/app.db`; `db.query`, `db.get`, `db.create`, `db.update`, `db.delete` on `data/collections.db`; `reply`;
//   `crypto.*`; `console.*`. One run is one transaction over both files, undone when the run throws or replies with
//   a status of 400 or more. Runs go one at a time.
//
// What it does not do (each throws, or is said below):
// - Members: no sign-in, no `members.*`, every 端 open to anyone (`INTERFACE.md` says who the harness let in).
//   The passwords in `data/people.json` are Argon2id hashes, which Node 22 cannot check without a package.
// - `signal` is dropped (there are no event streams or sockets here: their routes answer 501), `notify` is logged.
// - `files.*`, `waits.*`, `ai.*`, `secrets.*`, `services.*`, `qr.svg`: the services and secrets stayed with the
//   harness (`system.json` names them).
// - Timers and routines do not run. Time limits, data-call limits and body limits are not enforced.
// - `db.*`: filters `eq ne gt gte lt lte in null contains`, `sort`, `limit`, `offset`, `total`; no `search`, no
//   `aggregate`, no access rules (`RULES.md`), no slugs for new records, no uniqueness or relation checks
//   (`CONTENT-API.md` says what the harness checked).
// - TypeScript functions need Node 22.18 or later (it strips the types).

import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const SITE = path.join(ROOT, 'site');
const BACK = path.join(ROOT, 'back-end');
const PORT = Number(process.argv[2] || process.env.PORT || 8080);
// What the harness answers for a run that failed, so a page shows the same thing.
const FAILED = '这个功能出错了，请稍后再试。';

// One connection: the system's own tables in `main`, the collections attached as `content`.
const appDb = path.join(ROOT, 'data', 'app.db');
const db = new DatabaseSync(fs.existsSync(appDb) ? appDb : ':memory:');
const contentDb = path.join(ROOT, 'data', 'collections.db');
if (fs.existsSync(contentDb)) db.exec(`ATTACH DATABASE '${contentDb.replaceAll("'", "''")}' AS content`);
const defs = new Map();
try {
  for (const r of db.prepare('SELECT name, definition FROM content._collections').all()) defs.set(r.name, JSON.parse(r.definition));
} catch {}
const routes = fs.existsSync(path.join(BACK, 'routes.json')) ? JSON.parse(fs.readFileSync(path.join(BACK, 'routes.json'), 'utf8')) : [];

const q = (name) => `"${String(name).replaceAll('"', '""')}"`;
const now = () => new Date().toISOString().replace(/\.\d+Z$/, 'Z');
const unsupported = (what) => () => { throw new Error(`standalone/server.mjs 不提供 ${what}：见这个文件的开头。`); };

// A value as SQLite takes it: true and false as 1 and 0, a list or an object as its JSON.
function param(v) {
  if (v === undefined || v === null) return null;
  if (typeof v === 'boolean') return v ? 1 : 0;
  if (typeof v === 'object') return JSON.stringify(v);
  return v;
}
const params = (p) => (Array.isArray(p) ? p.map(param) : p && typeof p === 'object' ? Object.fromEntries(Object.entries(p).map(([k, v]) => [k, param(v)])) : []);
const plain = (row) => (row ? { ...row } : row);

// sql(text, params): the statement kinds a script may run, one statement at a time (HOST-API.md).
function statement(text) {
  const t = String(text).trim().replace(/;\s*$/, '');
  const first = (t.match(/^[A-Za-z]+/) || [''])[0].toLowerCase();
  if (!['select', 'with', 'insert', 'update', 'delete', 'replace'].includes(first)) throw new Error('sql 只能读和改数据（select、with、insert、update、delete、replace）。');
  return db.prepare(t);
}
function sqlCall(text, p, want) {
  const st = statement(text);
  const args = params(p ?? []);
  const call = (method) => (Array.isArray(args) ? st[method](...args) : st[method](args));
  if (want === 'run') {
    const r = call('run');
    return { changes: Number(r.changes), last_id: Number(r.lastInsertRowid) };
  }
  if (want === 'one') return plain(call('get')) ?? null;
  return call('all').map(plain);
}
const sql = Object.freeze(Object.assign((text, p) => sqlCall(text, p, 'all'), {
  one: (text, p) => sqlCall(text, p, 'one'),
  run: (text, p) => sqlCall(text, p, 'run'),
  many: (text, rows) => {
    db.exec('SAVEPOINT many');
    let changes = 0, last = null;
    try {
      for (const row of rows ?? []) {
        const r = sqlCall(text, row, 'run');
        changes += r.changes;
        last = r.last_id;
      }
    } catch (e) {
      db.exec('ROLLBACK TO many; RELEASE many');
      throw e;
    }
    db.exec('RELEASE many');
    return { changes, last_id: last };
  },
}));

// db.*: the collections, one table each in `content` (README.md says how a record is kept there).
function def(collection) {
  const d = defs.get(collection);
  if (!d) throw new Error(`没有集合“${collection}”。`);
  return d;
}
function record(d, row) {
  if (!row) return null;
  const out = {};
  for (const f of d.fields) {
    let v = row[f.name];
    if (v === null || v === undefined) continue;
    if (f.multiple) v = JSON.parse(v);
    else if (f.type === 'boolean') v = v === 1;
    else if (f.type === 'number' || f.type === 'relation') v = Number(v);
    out[f.name] = v;
  }
  out.id = Number(row.id);
  out._version = Number(row._version);
  out._updated_at = row._updated_at;
  return out;
}
function where(d, filter, args) {
  const parts = [];
  for (const [name, given] of Object.entries(filter ?? {})) {
    const f = name === 'id' ? { name: 'id', type: 'number' } : d.fields.find((x) => x.name === name);
    if (!f) throw new Error(`集合“${d.name}”没有字段“${name}”。`);
    const col = q(name);
    const ops = given !== null && typeof given === 'object' && !Array.isArray(given) ? Object.entries(given) : [['eq', given]];
    for (const [op, v] of ops) {
      if (f.multiple) {
        const has = (list) => `EXISTS (SELECT 1 FROM json_each(${col}) WHERE value IN (${list.map(() => '?').join(', ')}))`;
        const list = Array.isArray(v) ? v : [v];
        if (op === 'null') { parts.push(v ? `coalesce(json_array_length(${col}), 0) = 0` : `coalesce(json_array_length(${col}), 0) > 0`); continue; }
        args.push(...list.map(param));
        parts.push(op === 'ne' ? `NOT ${has(list)}` : has(list));
        continue;
      }
      const sqlOp = { eq: '=', ne: 'IS NOT', gt: '>', gte: '>=', lt: '<', lte: '<=' }[op];
      if (sqlOp) { args.push(param(v)); parts.push(`${col} ${sqlOp} ?`); }
      else if (op === 'in') { const l = Array.isArray(v) ? v : [v]; args.push(...l.map(param)); parts.push(`${col} IN (${l.map(() => '?').join(', ')})`); }
      else if (op === 'null') parts.push(v ? `${col} IS NULL` : `${col} IS NOT NULL`);
      else if (op === 'contains') { args.push(`%${String(v).replace(/[\\%_]/g, (c) => '\\' + c)}%`); parts.push(`${col} LIKE ? ESCAPE '\\'`); }
      else throw new Error(`筛选字段“${name}”用了未知的运算符“${op}”。`);
    }
  }
  return parts.length ? `WHERE ${parts.join(' AND ')}` : '';
}
function columns(d, data, old) {
  const out = {};
  for (const [k, v] of Object.entries(data ?? {})) {
    if (!d.fields.some((f) => f.name === k)) throw new Error(`集合“${d.name}”没有字段“${k}”。`);
    out[k] = param(v);
  }
  for (const f of d.fields) {
    const v = f.name in out ? out[f.name] : old?.[f.name];
    if (f.required && (v === null || v === undefined || v === '')) throw new Error(`“${f.title || f.name}”必须填写。`);
  }
  return out;
}
const dbApi = Object.freeze({
  query(collection, o = {}) {
    const d = def(collection), args = [];
    const w = where(d, o.filter, args);
    let order = 'id DESC';
    if (o.sort) {
      const desc = o.sort.startsWith('-'), f = desc ? o.sort.slice(1) : o.sort;
      if (f !== 'id' && !d.fields.some((x) => x.name === f)) throw new Error(`集合“${collection}”没有字段“${f}”。`);
      order = `${q(f)} ${desc ? 'DESC' : 'ASC'}, id ${desc ? 'DESC' : 'ASC'}`;
    }
    const limit = o.limit ?? 20, offset = o.offset ?? 0;
    if (o.owner !== undefined && o.owner !== null) { args.push(o.owner); }
    const owner = o.owner !== undefined && o.owner !== null ? `${w ? `${w} AND` : 'WHERE'} _owner = ?` : w;
    const rows = db.prepare(`SELECT * FROM content.${q(collection)} ${owner} ORDER BY ${order} LIMIT ? OFFSET ?`).all(...args, limit + 1, offset);
    const items = rows.slice(0, limit).map((r) => record(d, r));
    if (o.total === false) return { items, more: rows.length > limit };
    const total = Number(db.prepare(`SELECT count(*) AS n FROM content.${q(collection)} ${owner}`).get(...args).n);
    return { items, total, more: offset + items.length < total };
  },
  aggregate: unsupported('db.aggregate'),
  get(collection, id) {
    const d = def(collection);
    return record(d, db.prepare(`SELECT * FROM content.${q(collection)} WHERE id = ?`).get(Number(id)));
  },
  create(collection, data, opts) {
    const d = def(collection);
    const one = (item) => {
      const cols = columns(d, item);
      for (const f of d.fields) if (!(f.name in cols) && f.default !== undefined && f.default !== null) cols[f.name] = param(f.default);
      const max = Number(db.prepare(`SELECT coalesce(max(id), 0) AS n FROM content.${q(collection)}`).get().n);
      const names = ['id', ...Object.keys(cols), '_owner', '_version', '_submitted_at', '_updated_at'];
      const values = [max + 1, ...Object.values(cols), opts?.owner ?? current?.member?.id ?? null, 0, now(), now()];
      db.prepare(`INSERT INTO content.${q(collection)}(${names.map(q).join(', ')}) VALUES (${names.map(() => '?').join(', ')})`).run(...values);
      return max + 1;
    };
    return Array.isArray(data) ? data.map(one) : one(data);
  },
  update(collection, id, data, opts) {
    const d = def(collection);
    const old = db.prepare(`SELECT * FROM content.${q(collection)} WHERE id = ?`).get(Number(id));
    if (!old) throw new Error(`集合“${collection}”里没有线上的记录 ${id}。`);
    if (opts?.version !== undefined && opts?.version !== null && Number(opts.version) !== Number(old._version)) throw new Error(`记录 ${id} 已经被别人改过了（现在是第 ${old._version} 版）：重新读一次再改。`);
    const cols = columns(d, data, old);
    const sets = [...Object.keys(cols).map((c) => `${q(c)} = ?`), '_version = _version + 1', '_updated_at = ?'];
    db.prepare(`UPDATE content.${q(collection)} SET ${sets.join(', ')} WHERE id = ?`).run(...Object.values(cols), now(), Number(id));
    return Number(id);
  },
  delete(collection, id) {
    def(collection);
    const done = db.prepare(`DELETE FROM content.${q(collection)} WHERE id = ?`).run(Number(id));
    if (!done.changes) throw new Error(`集合“${collection}”里没有线上的记录 ${id}。`);
    return Number(id);
  },
});

// The host API, as globals, before any function file is loaded (HOST-API.md).
const replies = new WeakSet();
let current = null;
Object.assign(globalThis, {
  db: dbApi,
  sql,
  reply: (status, body, options) => { const r = { status, body, headers: options?.headers ?? null }; replies.add(r); return r; },
  signal: () => null,
  notify: (text) => console.log(`[notify] ${text}`),
  members: new Proxy({}, { get: (_, name) => unsupported(`members.${String(name)}`) }),
  files: Object.freeze({ text: unsupported('files.text'), save: unsupported('files.save') }),
  waits: Object.freeze({ set: unsupported('waits.set'), stop: unsupported('waits.stop'), get: unsupported('waits.get') }),
  ai: Object.freeze({ say: unsupported('ai.say'), decide: unsupported('ai.decide'), stop: unsupported('ai.stop'), reset: unsupported('ai.reset') }),
  secrets: Object.freeze({ get: unsupported('secrets.get'), set: unsupported('secrets.set') }),
  services: Object.freeze({ call: unsupported('services.call'), hmac: unsupported('services.hmac'), sign: unsupported('services.sign'), verify: unsupported('services.verify') }),
  qr: Object.freeze({ svg: unsupported('qr.svg') }),
});
Object.defineProperty(globalThis, 'crypto', {
  configurable: true,
  value: Object.freeze({
    randomUUID: () => crypto.randomUUID(),
    random: (n) => crypto.randomBytes(n).toString('hex'),
    sha256: (text) => crypto.createHash('sha256').update(String(text)).digest('hex'),
    hmac: (key, text) => crypto.createHmac('sha256', String(key)).update(String(text)).digest('hex'),
    equal: (a, b) => {
      const h = (s) => crypto.createHash('sha256').update(String(s)).digest();
      return crypto.timingSafeEqual(h(a), h(b));
    },
  }),
});

// Which function answers `method` at `address`: a route of routes.json, or a function's own address.
function find(method, address) {
  const asked = address.split('/').filter(Boolean);
  for (const r of routes) {
    const m = (r.method || 'GET').toUpperCase();
    if (!(m === '*' || m === method || (method === 'HEAD' && m === 'GET'))) continue;
    const pattern = r.path.split('/').filter(Boolean), found = {};
    let ok = true;
    for (let i = 0; i < pattern.length && ok; i++) {
      if (pattern[i] === '*' && i + 1 === pattern.length) { found['*'] = asked.slice(i).join('/'); return { route: r, params: found }; }
      if (i >= asked.length) ok = false;
      else if (pattern[i].startsWith(':')) found[pattern[i].slice(1)] = decodeURIComponent(asked[i]);
      else if (pattern[i] !== asked[i]) ok = false;
    }
    if (ok && pattern.length === asked.length) return { route: r, params: found };
  }
  const fn = asked.indexOf('_fn');
  if (fn >= 0) {
    for (let end = asked.length; end > fn + 1; end--) {
      const rel = asked.slice(0, end).join('/');
      for (const ext of ['.js', '.mjs', '.ts']) if (fs.existsSync(path.join(BACK, rel + ext))) return { file: path.join(BACK, rel + ext), params: {} };
    }
  }
  return null;
}
// A route's function as the harness reads it: `"fn": "a.js"` is `a`.
const bare = (name) => String(name).trim().replace(/\.js$/, '');
function code(name) {
  for (const ext of ['.js', '.mjs', '.ts']) {
    const file = path.join(BACK, '_fn', bare(name) + ext);
    if (fs.existsSync(file)) return file;
  }
  throw new Error(`back-end/_fn/ 里没有函数 ${name}。`);
}

async function call(file, req) {
  const handler = (await import(pathToFileURL(file).href)).default;
  if (typeof handler !== 'function') throw new Error(`${path.relative(ROOT, file)} 没有 export default 一个函数。`);
  db.exec('BEGIN IMMEDIATE');
  current = req;
  try {
    const out = await handler(req);
    const answer = out && typeof out === 'object' && replies.has(out) ? out : { status: 200, body: out ?? null, json: true };
    db.exec(answer.status >= 400 ? 'ROLLBACK' : 'COMMIT');
    return answer;
  } catch (e) {
    db.exec('ROLLBACK');
    throw e;
  } finally {
    current = null;
  }
}

function send(res, status, body, headers = {}) {
  const json = !(typeof body === 'string' || body instanceof Uint8Array);
  res.writeHead(status, { 'content-type': json ? 'application/json; charset=utf-8' : 'text/plain; charset=utf-8', 'cache-control': 'no-store', ...headers });
  res.end(json ? JSON.stringify(body) : body);
}

const TYPES = { html: 'text/html; charset=utf-8', js: 'text/javascript; charset=utf-8', mjs: 'text/javascript; charset=utf-8', css: 'text/css; charset=utf-8',
  json: 'application/json', svg: 'image/svg+xml', png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', avif: 'image/avif',
  ico: 'image/x-icon', woff: 'font/woff', woff2: 'font/woff2', txt: 'text/plain; charset=utf-8', xml: 'application/xml', pdf: 'application/pdf', mp4: 'video/mp4', webmanifest: 'application/manifest+json' };
function serveFile(res, file, status = 200) {
  res.writeHead(status, { 'content-type': TYPES[path.extname(file).slice(1).toLowerCase()] || 'application/octet-stream' });
  res.end(fs.readFileSync(file));
}
function staticFile(res, address) {
  const rel = decodeURIComponent(address).replace(/^\/+/, '');
  const inside = (p) => p.startsWith(SITE + path.sep) || p === SITE;
  const tries = rel === '' || rel.endsWith('/') ? [rel + 'index.html'] : [rel, rel + '.html', rel + '/index.html'];
  for (const t of tries) {
    const p = path.join(SITE, t);
    if (inside(p) && fs.existsSync(p) && fs.statSync(p).isFile()) return serveFile(res, p);
  }
  // The 200.html of the folder of a 端 the address is in, or else the site's.
  const first = rel.split('/')[0];
  const dir = rel.includes('/') && fs.existsSync(path.join(SITE, first)) && fs.statSync(path.join(SITE, first)).isDirectory() ? first : '';
  const fallback = path.join(SITE, dir, '200.html');
  if (inside(fallback) && fs.existsSync(fallback)) return serveFile(res, fallback);
  const missing = path.join(SITE, '404.html');
  if (fs.existsSync(missing)) return serveFile(res, missing, 404);
  send(res, 404, 'Not found');
}

let line = Promise.resolve();
const server = http.createServer((req, res) => {
  const chunks = [];
  req.on('data', (c) => chunks.push(c));
  req.on('end', () => {
    line = line.then(() => answer(req, res, Buffer.concat(chunks))).catch((e) => { console.error(e); if (!res.headersSent) send(res, 500, { error: FAILED }); });
  });
});

async function answer(req, res, bytes) {
  const url = new URL(req.url, 'http://localhost');
  const found = find(req.method, url.pathname);
  if (!found) {
    if (req.method === 'GET' || req.method === 'HEAD') return staticFile(res, url.pathname);
    return send(res, 405, { error: 'Method not allowed' });
  }
  if (found.route?.stream || found.route?.socket) return send(res, 501, { error: 'standalone/server.mjs 不提供事件流和 WebSocket：见这个文件的开头。' });
  const type = String(req.headers['content-type'] || '').toLowerCase();
  const text = bytes.toString('utf8');
  let body = null;
  if (text) {
    if (type.startsWith('application/x-www-form-urlencoded')) body = Object.fromEntries(new URLSearchParams(text));
    else if (type.includes('json') || !type) { try { body = JSON.parse(text); } catch { body = null; } }
    else body = text;
  }
  const headers = {};
  for (const [name, value] of Object.entries(req.headers)) headers[name] = Array.isArray(value) ? value.join(', ') : value;
  const cookies = Object.fromEntries(String(req.headers.cookie || '').split(';').map((c) => c.trim().split('=')).filter(([n]) => n).map(([n, ...v]) => [n, v.join('=')]));
  const run = {
    // Called through a route, `req.path` is the function's own address, as the harness gave it (HOST-API.md).
    method: req.method, path: found.route ? `/_server/_fn/${bare(found.route.fn)}` : url.pathname, query: Object.fromEntries(url.searchParams), body, member: null, headers, cookies, files: [], raw: text,
    ip: req.socket.remoteAddress, timer: false, assistant: false, params: found.params, wait: null, turn: null, bytes: () => new Uint8Array(bytes),
  };
  let out;
  try {
    out = await call(found.file ?? code(found.route.fn), run);
  } catch (e) {
    console.error(e);
    return send(res, 500, { error: FAILED });
  }
  if (out.json) return send(res, 200, out.body);
  send(res, out.status, out.body ?? '', out.headers ?? {});
}

server.listen(PORT, () => console.log(`http://localhost:${server.address().port}`));
