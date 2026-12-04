// A reference back end for a system taken out of CMS Harness. Needs Node 22.13 or later and nothing else (no npm):
//
//     node standalone/server.mjs [port]          (port: 8080, or $PORT; it listens on 127.0.0.1, or on $HOST)
//
// What it does:
// - Serves `site/` as a plain static host would: `/a` is `a.html`, `/a/` is `a/index.html`; an address with no file
//   is answered by the `200.html` of its 端 (or of the site) when there is one, else by `404.html` with 404.
// - Serves the uploads as the harness sent them (`UPLOADS`): a picture, a sound or a video as what it is; a PDF and
//   any other file only as a download, so a visitor's file never acts as a page of the site.
// - A front end wrapped into a 端 as it came (`system.json`'s `as_is`) was built for the root of an address: each is
//   answered at the root of a port of its own, the ones after the site's, printed at start. On the site's port,
//   `/<端>/…` is sent there.
// - Answers the addresses of `back-end/_server/routes.json`, and `/_fn/<name>` and `/<端>/_fn/<name>`, by running the
//   function files under `back-end/` with the host API of `HOST-API.md`: `sql`, `sql.one`, `sql.run`, `sql.many` on
//   `data/app.db`; `db.query`, `db.get`, `db.create`, `db.update`, `db.delete` on `data/collections.db`; `reply`;
//   `crypto.*`; `console.*`. Only the addresses the harness answered: a route's function (`back-end/_server/_fn/`)
//   and a module (a name, or a folder below `_fn`, beginning with `_`) have none of their own.
// - One run is one transaction over both files, undone when the run throws, replies with a status of 400 or more,
//   gives an answer that cannot be sent (checked as the harness checks it), or runs past its time. Runs go one at a
//   time, each in a process of its own (a few are started ahead), so a function file is loaded afresh for every
//   run, as in the harness.
//
// Its guards, at the top of the file: what `back-end/_server/server.json` says, else the harness's own defaults.
// - `TIME_MS` (a route's `time_ms` for its function): a run still going then is undone and answered 500. One that
//   never lets go (a loop that never waits, one long SQL statement) is ended `GRACE_MS` later.
// - `MEMORY_MB`: a run's script gets the harness's 32 MB (one more in a process started ahead), and six times its
//   request body more, as in the harness; one that needs more is ended and answered 500. Byte buffers
//   (`ArrayBuffer`, `Buffer`) are kept outside that limit in Node: only the time limit stops them.
// - A run's process ends with the server when it can: a run busy in a loop when the server alone was killed
//   (`kill <pid>`) goes on, holding the database, until it is ended too (Ctrl+C ends both).
// - `MAX_BODY`: a function takes a request body up to it; a larger one is answered 413. Elsewhere a body is read to
//   its end and dropped, as the harness does not look at it.
// - An address that climbs out of its folder (`../`, encoded once or twice) is refused (403), as the harness's
//   shield refuses it.
// - A failure nobody waits for (a rejected promise no one awaits) is logged; it does not end the run.
// - A port it cannot listen on ends it, saying which.
//
// What it does not do (each throws, or is said below):
// - Members: no sign-in, no `members.*`, every 端 open to anyone (`INTERFACE.md` says who the harness let in): it
//   listens on this machine alone unless `$HOST` says otherwise. The passwords in `data/people.json` are Argon2id
//   hashes, which Node 22 cannot check without a package. Members' own files (`data/member-files/`) are not served.
// - `signal` is dropped (there are no event streams or sockets here: their routes answer 501), `notify` is logged.
// - `files.*`, `waits.*`, `ai.*`, `secrets.*`, `services.*`, `qr.svg`: the services and secrets stayed with the
//   harness (`system.json` names them).
// - Timers and routines do not run. Data-call limits are not enforced. The rest of the harness's shield (limits per
//   client, refusing other requests shaped like an attack, crawlers taking pages in bulk) stayed with the harness.
// - `db.*`: filters `eq ne gt gte lt lte in null contains`, `sort`, `limit`, `offset`, `total`; no `search`, no
//   `aggregate`, no access rules (`RULES.md`), no slugs for new records. What a function writes is checked as the
//   harness checks it (type, options, dates, required fields, defaults, relations, picture paths and that the file
//   is there); a unique field is held by its UNIQUE index in `data/collections.db`. Rich text is kept only as plain
//   text: one with markup (`<`, `>`, `&`, a carriage return, a no-break space, a U+FEFF first) fails the run, as
//   there is nothing here to clean it with as the harness does. A filter or sort on a field without an index is not
//   refused (`CONTENT-API.md` says what the harness checked). An integer past 2^53 comes as the nearest number, as
//   in the harness.
// - Not as the harness: a multipart body is not taken apart (`req.files` is always empty, `req.body` is its text);
//   `req.ip` is the address that connected (a proxy's, behind one); a cookie's value keeps its quotes; `sql(…)` runs
//   the first statement of its text and ignores what follows a `;`; a function's script also sees Node's globals.
//   On the site's port `/<端>/…` is sent to `http://<host>:<its port>/`: behind a proxy that opens one port, have
//   the proxy send each 端's address to its port.
// - TypeScript functions need Node 22.18 or later (it strips the types).

import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fork } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const SITE = path.join(ROOT, 'site');
const BACK = path.join(ROOT, 'back-end');
const PORT = Number(process.argv[2] ?? (process.env.PORT || 8080));
const HOST = process.env.HOST || '127.0.0.1';
const readJson = (file, none) => (fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : none);
const SETTINGS = readJson(path.join(BACK, '_server', 'server.json'), {});
const SYSTEM = readJson(path.join(ROOT, 'system.json'), {});

// The guards: how long one run may take (the harness's default is 500 ms), and the largest request body (20 MB;
// `max_body_mb` may raise it to 512).
const TIME_MS = Number(SETTINGS.run?.time_ms) > 0 ? Number(SETTINGS.run.time_ms) : 500;
const MEMORY_MB = 32;
const MAX_BODY = Math.round((Number(SETTINGS.max_body_mb) > 0 ? Math.min(Number(SETTINGS.max_body_mb), 512) : 20) * 1048576);
// What the harness sends an upload as, by its extension (filled in by the take-out).
const UPLOADS = {};
const UPLOAD_URL = SYSTEM.name && SYSTEM.name !== 'site' ? `/uploads/~${SYSTEM.name}/` : '/uploads/';
// The 端 holding a front end wrapped as it came, each at the root of a port of its own.
const WRAPPED = Object.keys(SYSTEM.as_is ?? {}).filter((end) => end && fs.existsSync(path.join(SITE, end)));
// What the harness answers for a run that failed, so a page shows the same thing.
const FAILED = '这个功能出错了，请稍后再试。';
const JSON_TYPE = 'application/json; charset=utf-8';
// What the harness puts on every answer a function's reply did not set itself (`src/web/mod.rs`, `headers`).
const DEFAULTS = { 'x-content-type-options': 'nosniff', 'referrer-policy': 'strict-origin-when-cross-origin', 'x-frame-options': 'SAMEORIGIN', 'permissions-policy': 'camera=(), microphone=(), geolocation=()' };

const isFile = (f) => { try { return fs.statSync(f).isFile(); } catch { return false; } };
const isDir = (f) => { try { return fs.statSync(f).isDirectory(); } catch { return false; } };

// The routes as the harness reads them: method, path and function name trimmed, `.js` after the name dropped.
const trimmed = (v) => (typeof v === 'string' ? v.trim() : '');
const routes = readJson(path.join(BACK, '_server', 'routes.json'), []).map((r) => ({
  ...r, method: (typeof r.method === 'string' ? r.method : 'GET').trim().toUpperCase(), path: trimmed(r.path), fn: trimmed(r.fn).replace(/(\.js)+$/, ''),
}));
// In a run's process: one connection, the system's own tables in `main`, the collections attached as `content`;
// the collections' definitions.
let db, defs;
// Every integer read exactly, then given as a number: one past 2^53 as the nearest, as the harness's engine gives it.
const prep = (text) => { const st = db.prepare(text); st.setReadBigInts(true); return st; };
const num = (v) => (typeof v === 'bigint' ? Number(v) : v);

const q = (name) => `"${String(name).replaceAll('"', '""')}"`;
const now = () => new Date().toISOString().replace(/\.\d+Z$/, 'Z');
const unsupported = (what) => () => { throw new Error(`standalone/server.mjs 不提供 ${what}：见这个文件的开头。`); };

// A call after the run's answer is decided (a promise of it waking later, or a run past its time) is refused: it
// would not be undone.
let over = false;
function live() {
  if (over) throw new Error('这次运行已经结束了：它后来做的事都不算。');
}

// A value as SQLite takes it: true and false as 1 and 0, a list or an object as its JSON.
function param(v) {
  if (v === undefined || v === null) return null;
  if (typeof v === 'boolean') return v ? 1 : 0;
  if (typeof v === 'object') return JSON.stringify(v);
  return v;
}
const params = (p) => (Array.isArray(p) ? p.map(param) : p && typeof p === 'object' ? Object.fromEntries(Object.entries(p).map(([k, v]) => [k, param(v)])) : []);
const plain = (row) => (row ? Object.fromEntries(Object.entries(row).map(([k, v]) => [k, num(v)])) : row);

// sql(text, params): the statement kinds a script may run, one statement at a time (HOST-API.md).
function statement(text) {
  const t = String(text).trim().replace(/;\s*$/, '');
  const first = (t.match(/^[A-Za-z]+/) || [''])[0].toLowerCase();
  if (!['select', 'with', 'insert', 'update', 'delete', 'replace'].includes(first)) throw new Error('sql 只能读和改数据（select、with、insert、update、delete、replace）。');
  return prep(t);
}
function sqlCall(text, p, want) {
  live();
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
    live();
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
  live();
  const d = defs.get(collection);
  if (!d) throw new Error(`没有集合“${collection}”。`);
  return d;
}
// A record as the harness gives it: every declared field, `null` when it has no value.
function record(d, row) {
  if (!row) return null;
  const out = {};
  for (const f of d.fields) {
    let v = num(row[f.name]) ?? null;
    if (v !== null) {
      if (f.multiple) v = JSON.parse(v);
      else if (f.type === 'boolean') v = v === 1;
      else if (f.type === 'number' || f.type === 'relation') v = Number(v);
    }
    out[f.name] = v;
  }
  out.id = num(row.id);
  out._version = num(row._version);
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
// One value checked as the harness checks it (`schema::check_value`). Rich text only as plain text, which the
// harness keeps as it is; `kept`, a value the record already holds, is not refused for its markup.
const MAX_TEXT = 100_000, MAX_RICHTEXT = 1_000_000, MAX_ITEMS = 1000;
const chars = (s) => { let n = 0; for (const _ of s) n++; return n; };
function validDate(s) {
  const m = /^(\d{4})-(\d{2})-(\d{2})(T(\d{2}):(\d{2}):(\d{2})Z)?$/.exec(s);
  if (!m) return false;
  const y = Number(m[1]), leap = y % 4 === 0 && (y % 100 !== 0 || y % 400 === 0);
  const days = [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][Number(m[2]) - 1];
  return Boolean(days) && Number(m[3]) >= 1 && Number(m[3]) <= days && (!m[4] || (Number(m[5]) < 24 && Number(m[6]) < 60 && Number(m[7]) < 60));
}
function checked(f, value, kept) {
  if (value === null) return null;
  const bad = (v, why) => new Error(`字段“${f.name}”的值 ${String(JSON.stringify(v)).slice(0, 50)} 不合法：${why}`);
  const one = (v) => {
    const s = typeof v === 'string' ? v : null;
    if (s?.includes('\0')) throw bad(v, '文字里不能有空字符（U+0000），请去掉它。');
    const is = {
      text: s !== null && chars(s) <= MAX_TEXT,
      richtext: s !== null && chars(s) <= MAX_RICHTEXT && (kept || !/[<>&\r\u00a0]|^\ufeff/.test(s)),
      number: typeof v === 'number' && Number.isFinite(v),
      boolean: typeof v === 'boolean',
      date: s !== null && validDate(s),
      select: s !== null && (f.options ?? []).includes(s),
      media: s !== null && ((s.startsWith('/uploads/') && !s.includes('..')) || s.startsWith('http://') || s.startsWith('https://')),
      relation: Number.isInteger(v) && v > 0,
    }[f.type];
    if (is === false) throw bad(v, f.type === 'richtext' && s !== null ? '富文本里有标记（<、>、&、回车、不换行空格，或者开头的 U+FEFF）：harness 会清理它，standalone/server.mjs 没有清理的办法，只收纯文字。' : `不是“${f.type}”字段能存的值（HOST-API.md 说每种字段收什么）。`);
    return v;
  };
  if (!f.multiple) return one(value);
  if (!Array.isArray(value)) throw bad(value, '多值字段必须是数组。');
  if (value.length > MAX_ITEMS) throw bad(value, `数组有 ${value.length} 个元素，超过上限 ${MAX_ITEMS}。`);
  const out = [];
  for (const it of value) {
    one(it);
    if (f.type !== 'media' && out.includes(it)) throw bad(value, `数组里有重复的元素 ${JSON.stringify(it)}。`);
    out.push(it);
  }
  return out;
}
const empty = (v) => v === null || v === '' || (Array.isArray(v) && !v.length);
// What `given` makes of a record (`old`, the record as it is, for an update), checked as the harness checks a
// function's write (`schema::normalize`, the defaults, the picture files, the relations): the columns to write.
function columns(d, given, old) {
  // What a script passes reaches the harness as JSON: `undefined` left out, `NaN` as null.
  const data = given === undefined ? null : JSON.parse(JSON.stringify(given));
  if (data === null || typeof data !== 'object' || Array.isArray(data)) throw new Error('要写入的内容必须是 JSON 对象：请传入形如 {"字段名": 值} 的对象。');
  for (const k of Object.keys(data)) if (!d.fields.some((f) => f.name === k)) throw new Error(`集合“${d.name}”没有字段“${k}”。`);
  const out = {}, doc = {};
  for (const f of d.fields) {
    const v = f.name in data ? checked(f, data[f.name]) : old ? checked(f, old[f.name], true) : undefined;
    const none = f.default === undefined || f.default === null;
    if (f.required && (v === undefined ? none : empty(v))) throw new Error(`字段“${f.name}”是必填的：请提供一个非空的值。`);
    if (f.name in data) out[f.name] = v;
    else if (!old && !none) out[f.name] = checked(f, f.default);
    doc[f.name] = f.name in out ? out[f.name] : v;
  }
  for (const f of d.fields) {
    for (const p of [data[f.name]].flat()) {
      if (f.type !== 'media' || typeof p !== 'string' || !p.startsWith(UPLOAD_URL)) continue;
      // A width asked for after the name (`?w=640`) is still that file; `m/` is a member's own.
      const name = p.slice(UPLOAD_URL.length).split(/[?#]/)[0];
      const [dir, own] = name.startsWith('m/') ? [path.join(ROOT, 'data', 'member-files'), name.slice(2)] : [path.join(SITE, ...UPLOAD_URL.split('/').filter(Boolean)), name];
      const m = /^[0-9a-f]{32}\.(.+)$/.exec(own);
      if (!m || !Object.hasOwn(UPLOADS, m[1]) || !isFile(path.join(dir, own))) throw new Error(`字段“${f.name}”里的 ${p} 不存在：没有上传过这个文件，请先上传，再填上传后得到的路径。`);
    }
    for (const id of [doc[f.name]].flat()) {
      if (f.type !== 'relation' || id === null || id === undefined) continue;
      if (!defs.has(f.target) || !prep(`SELECT 1 FROM content.${q(f.target)} WHERE id = ?`).get(id)) throw new Error(`“${f.title}”选的内容不存在。`);
    }
  }
  return Object.fromEntries(Object.entries(out).map(([k, v]) => [k, param(v)]));
}
const count = (collection, filter = '', args = []) => num(prep(`SELECT count(*) AS n FROM content.${q(collection)} ${filter}`).get(...args).n);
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
    const rows = prep(`SELECT * FROM content.${q(collection)} ${owner} ORDER BY ${order} LIMIT ? OFFSET ?`).all(...args, limit + 1, offset);
    const items = rows.slice(0, limit).map((r) => record(d, r));
    if (o.total === false) return { items, more: rows.length > limit };
    const total = count(collection, owner, args);
    return { items, total, more: offset + items.length < total };
  },
  aggregate: unsupported('db.aggregate'),
  get(collection, id) {
    const d = def(collection);
    return record(d, prep(`SELECT * FROM content.${q(collection)} WHERE id = ?`).get(Number(id)));
  },
  create(collection, data, opts) {
    const d = def(collection);
    const list = Array.isArray(data) ? data : [data];
    if (d.single && (list.length > 1 || count(collection) > 0)) throw new Error(`集合“${collection}”是单例集合，只能有一条记录：已经有了就用 db.update 改它。`);
    const one = (item) => {
      const cols = columns(d, item);
      // The harness numbers every collection's records as one, never giving a number twice (`_ids`).
      const id = num(prep('UPDATE content._ids SET next = next + 1 RETURNING next - 1 AS id').get().id);
      const names = ['id', ...Object.keys(cols), '_owner', '_version', '_submitted_at', '_updated_at'];
      const values = [id, ...Object.values(cols), opts?.owner ?? null, 0, now(), now()];
      prep(`INSERT INTO content.${q(collection)}(${names.map(q).join(', ')}) VALUES (${names.map(() => '?').join(', ')})`).run(...values);
      return id;
    };
    return Array.isArray(data) ? data.map(one) : one(data);
  },
  update(collection, id, data, opts) {
    const d = def(collection);
    const old = prep(`SELECT * FROM content.${q(collection)} WHERE id = ?`).get(Number(id));
    if (!old) throw new Error(`集合“${collection}”里没有线上的记录 ${id}。`);
    if (opts?.version !== undefined && opts?.version !== null && Number(opts.version) !== Number(old._version)) throw new Error(`记录 ${id} 已经被别人改过了（现在是第 ${old._version} 版）：重新读一次再改。`);
    const cols = columns(d, data, record(d, old));
    const sets = [...Object.keys(cols).map((c) => `${q(c)} = ?`), '_version = _version + 1', '_updated_at = ?'];
    prep(`UPDATE content.${q(collection)} SET ${sets.join(', ')} WHERE id = ?`).run(...Object.values(cols), now(), Number(id));
    return Number(id);
  },
  delete(collection, id) {
    def(collection);
    const done = prep(`DELETE FROM content.${q(collection)} WHERE id = ?`).run(Number(id));
    if (!Number(done.changes)) throw new Error(`集合“${collection}”里没有线上的记录 ${id}。`);
    return Number(id);
  },
});

// The host API, as globals, before any function file is loaded (HOST-API.md).
const replies = new WeakSet();
function host() {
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
}

const decode = (s) => { try { return decodeURIComponent(s); } catch { return s; } };
// A route of routes.json that answers `method` at `address`, as the front end asked it.
function route(method, address) {
  const asked = address.split('/').filter(Boolean);
  for (const r of routes) {
    const m = r.method;
    if (!(m === '*' || m === method || (method === 'HEAD' && m === 'GET'))) continue;
    const pattern = r.path.split('/').filter(Boolean), found = {};
    let ok = true;
    for (let i = 0; i < pattern.length && ok; i++) {
      if (pattern[i] === '*' && i + 1 === pattern.length) { found['*'] = asked.slice(i).join('/'); return { route: r, params: found }; }
      if (i >= asked.length) ok = false;
      else if (pattern[i].startsWith(':')) found[pattern[i].slice(1)] = decode(asked[i]);
      else if (pattern[i] !== asked[i]) ok = false;
    }
    if (ok && pattern.length === asked.length) return { route: r, params: found };
  }
  return null;
}
// The function file at an address, as the harness found it (`func::find`): the file at the address, else the
// nearest above it (eight at most), never above `_fn`, never a module; never in the back end's folder.
const EXTS = ['.js', '.mjs', '.ts'];
function fnFile(segs) {
  const at = segs.indexOf('_fn');
  if (at < 0 || segs[0].toLowerCase() === '_server' || segs.at(-1).includes('.') || segs.at(-1) === '_fn') return null;
  for (let end = segs.length, tries = 0; end > at + 1 && tries < 8; end--, tries++) {
    const stem = segs.slice(0, end);
    if (stem.slice(at + 1).some((s) => s.startsWith('_') && s !== '_fn')) continue;
    for (const ext of EXTS) if (isFile(path.join(BACK, ...stem) + ext)) return path.join(BACK, ...stem) + ext;
  }
  return null;
}
// A route's function, in the back end's folder.
function code(name) {
  for (const ext of EXTS) {
    const file = path.join(BACK, '_server', '_fn', name + ext);
    if (isFile(file)) return file;
  }
  throw new Error(`back-end/_server/_fn/ 里没有函数 ${name}。`);
}

// What a run's result is sent as, checked as the harness checks it (`func::http_reply`), while the run can still be
// undone: a header the answer cannot carry fails the run.
const FRAMING = ['content-length', 'transfer-encoding', 'connection', 'keep-alive', 'upgrade', 'te', 'trailer', 'proxy-connection'];
const TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const json = (v) => Buffer.from(JSON.stringify(v === undefined ? null : v) ?? 'null');
function answerOf(out) {
  if (!(out && typeof out === 'object' && replies.has(out))) return { status: 200, headers: { 'content-type': JSON_TYPE }, bytes: json(out) };
  const status = Number.isInteger(out.status) && out.status >= 200 && out.status < 600 ? out.status : 200;
  const bin = out.body instanceof ArrayBuffer || ArrayBuffer.isView(out.body);
  const given = out.headers;
  if ((given === null || given === undefined) && !bin) return { status, headers: { 'content-type': JSON_TYPE }, bytes: json(out.body) };
  if (given !== null && given !== undefined && (typeof given !== 'object' || Array.isArray(given))) throw new Error('reply 的第三个参数是 { headers: { "Content-Type": "text/plain" } }。');
  const headers = {};
  for (const [raw, value] of Object.entries(given ?? {})) {
    // Left out, as on its way to the harness as JSON.
    if (value === undefined) continue;
    const name = raw.toLowerCase();
    if (FRAMING.includes(name)) throw new Error(`reply 不能设 ${name}：回答怎么在连接上分段是服务器的事。`);
    if (!TOKEN.test(name)) throw new Error(`“${name}”不是一个能用的头名字。`);
    const text = (v) => (typeof v === 'string' ? v : JSON.stringify(v));
    const values = name === 'set-cookie' && Array.isArray(value) ? value.map(text) : [text(value)];
    if (name === 'set-cookie' && !values.length) continue;
    for (const v of values) {
      if (/[\u0000-\u0008\u000a-\u001f\u007f-\u009f]/.test(v)) throw new Error(`reply 的 ${name} 里不能有换行或控制字符。`);
      if (name === 'set-cookie') {
        const first = v.split(';')[0], eq = first.indexOf('=');
        const cookie = eq < 0 ? '' : first.slice(0, eq).trim();
        if (!TOKEN.test(cookie)) throw new Error(`Set-Cookie 要写成 名字=值; 属性…，收到的是“${v}”。`);
        const own = cookie.toLowerCase().replace(/^__(host|secure)-/, '');
        if (own.startsWith('hc_') || own.startsWith('hc-')) throw new Error(`不能设 ${cookie} 这个 cookie：hc_ 开头的是 harness 自己的。给它起个自己的名字。`);
      }
    }
    // Node sends a header's text as Latin-1, a byte a character: given the bytes of its UTF-8, it sends what the
    // harness sends (`filename="订单.csv"` as its UTF-8 bytes).
    const wire = values.map((v) => Buffer.from(v, 'utf8').toString('latin1'));
    headers[name] = name === 'set-cookie' ? wire : wire[0];
  }
  const typed = typeof headers['content-type'] === 'string' ? headers['content-type'].toLowerCase() : null;
  let bytes;
  if (bin) {
    bytes = Buffer.from(out.body instanceof ArrayBuffer ? new Uint8Array(out.body) : new Uint8Array(out.body.buffer, out.body.byteOffset, out.body.byteLength));
    if (!typed) headers['content-type'] = 'application/octet-stream';
  } else if (typeof out.body === 'string' && typed && !typed.includes('json')) {
    bytes = Buffer.from(out.body, 'utf8');
  } else {
    if (!typed) headers['content-type'] = JSON_TYPE;
    bytes = json(out.body);
  }
  return { status, headers, bytes };
}

// A process for one run, started ahead: it opens the databases, then waits for its run. A process, not a thread: one
// that runs out of memory in a single step, or is stuck inside one SQL statement, is ended alone (a thread can take
// the whole server with it, or never stop). Starting one takes tens of milliseconds, so a few wait ready; each runs
// one function file once, so the file is made afresh every run.
// ponytail: 4 kept ready (about 23 MB each), for about 60 runs a second (README.md); one process running many runs would be faster, and
// would keep a function file's state from one run to the next, which the harness never does.
const SPARES = 4;
// Room for a request body of up to 1/6 MB with them (below); a run with a larger body starts a process of its own.
const SPARE_MB = MEMORY_MB + 1;
// How long past its time a run that never lets go (a loop, one long SQL statement) has before it is ended from here.
// ponytail: a commit that itself takes longer than this is ended halfway and answered 500, though SQLite may have
// kept it; none takes near a second.
const GRACE_MS = 1000;
const spares = [];
function runner(memory) {
  const c = fork(fileURLToPath(import.meta.url), ['--run'], { execArgv: [...process.execArgv, `--max-old-space-size=${memory}`], serialization: 'advanced' });
  c.on('error', (e) => console.error('一次运行出错了：', e));
  return { c, ready: new Promise((done) => c.once('message', done)), gone: new Promise((done) => c.once('exit', done)) };
}
const fill = () => { while (spares.length < SPARES) spares.push(runner(SPARE_MB)); };

// One run, in a process of its own: `answered`, its answer, or null when it failed or was stopped (at its time, or
// past its memory); `gone`, when the process is gone, and its transaction with it: the next run starts after that.
function call(file, req, bytes, timeMs) {
  // The harness's room for a run: its own, and the request's body six times over (as text, parsed, as bytes).
  const memory = MEMORY_MB + Math.ceil((6 * bytes.length) / 1048576);
  const { c, ready, gone } = memory <= SPARE_MB && spares.length ? spares.shift() : runner(memory);
  let timer;
  const answered = new Promise((done) => {
    ready.then(() => {
      c.on('message', (m) => {
        done(m);
        c.kill('SIGKILL');
      });
      c.send({ file, req, bytes, timeMs });
      timer = setTimeout(() => {
        console.error(`${path.relative(ROOT, file)}：运行超过了 ${timeMs} 毫秒，停下了。`);
        c.kill('SIGKILL');
      }, timeMs + GRACE_MS);
    });
    gone.then(() => done(null));
  });
  // The next process is started once this run is over, not while it runs.
  gone.then(() => {
    clearTimeout(timer);
    fill();
  });
  return { answered, gone };
}

// The run's side of `call`. It alone decides whether its run is kept: at its time (its own timer, or the check
// before the commit when it was too busy for the timer) it is undone and answered null.
async function runOne() {
  // node:sqlite says once per process that it is new; a line in the log for every run says nothing.
  const warn = process.emitWarning;
  process.emitWarning = () => {};
  const { DatabaseSync } = await import('node:sqlite');
  process.emitWarning = warn;
  const appDb = path.join(ROOT, 'data', 'app.db'), contentDb = path.join(ROOT, 'data', 'collections.db');
  db = new DatabaseSync(fs.existsSync(appDb) ? appDb : ':memory:');
  db.exec('PRAGMA busy_timeout = 5000');
  if (fs.existsSync(contentDb)) db.exec(`ATTACH DATABASE '${contentDb.replaceAll("'", "''")}' AS content`);
  defs = new Map();
  try {
    for (const r of prep('SELECT name, definition FROM content._collections').all()) defs.set(r.name, JSON.parse(r.definition));
  } catch {}
  host();
  process.on('unhandledRejection', (e) => console.error('一个没有人等的 Promise 失败了：', e));
  // The server gone, nothing waits for this one.
  process.on('disconnect', () => process.exit(0));
  const run = new Promise((done) => process.once('message', done));
  process.send('ready');
  const { file, req, bytes, timeMs } = await run;
  const end = performance.now() + timeMs;
  db.exec('BEGIN IMMEDIATE');
  const finish = (answer) => {
    if (over) return;
    over = true;
    clearTimeout(stop);
    const sent = performance.now() <= end ? answer : null;
    db.exec(sent && sent.status < 400 ? 'COMMIT' : 'ROLLBACK');
    process.send(sent);
  };
  const stop = setTimeout(() => {
    console.error(`${path.relative(ROOT, file)}：运行超过了 ${timeMs} 毫秒，停下了。`);
    finish(null);
  }, timeMs);
  try {
    const handler = (await import(pathToFileURL(file).href)).default;
    if (typeof handler !== 'function') throw new Error(`${path.relative(ROOT, file)} 没有 export default 一个函数。`);
    finish(answerOf(await handler({ ...req, bytes: () => new Uint8Array(bytes) })));
  } catch (e) {
    if (!over) console.error(e);
    finish(null);
  }
}

function send(res, status, body, headers = {}) {
  const text = typeof body === 'string' || body instanceof Uint8Array;
  res.writeHead(status, { 'content-type': text ? 'text/plain; charset=utf-8' : JSON_TYPE, 'cache-control': 'no-store', ...headers });
  res.end(text ? body : JSON.stringify(body));
}

const TYPES = { html: 'text/html; charset=utf-8', js: 'text/javascript; charset=utf-8', mjs: 'text/javascript; charset=utf-8', css: 'text/css; charset=utf-8',
  json: 'application/json', svg: 'image/svg+xml', png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', avif: 'image/avif',
  ico: 'image/x-icon', woff: 'font/woff', woff2: 'font/woff2', txt: 'text/plain; charset=utf-8', xml: 'application/xml', pdf: 'application/pdf', mp4: 'video/mp4', webmanifest: 'application/manifest+json' };
function serveFile(res, file, status = 200) {
  res.writeHead(status, { 'content-type': TYPES[path.extname(file).slice(1).toLowerCase()] || 'application/octet-stream' });
  res.end(fs.readFileSync(file));
}
// `site/` (or a wrapped 端's folder, at the root of its own port) as a plain static host serves it.
// The uploads are answered by `upload` alone: reached any other way (`%2F`, another case or `ſ` for `s` on a disk
// that ignores them, `..`), they are not files of the site. The disk says where a name lands.
const real = (p) => { try { return fs.realpathSync.native(p); } catch { return p; } };
const UPLOADED = path.join(real(SITE), 'uploads').toLowerCase() + path.sep;
function staticFile(res, address, end) {
  const root = path.join(SITE, end);
  const inside = (p) => (p.startsWith(root + path.sep) || p === root) && !real(p).toLowerCase().startsWith(UPLOADED);
  const rel = decode(address).replace(/^\/+/, '');
  const tries = rel === '' || rel.endsWith('/') ? [rel + 'index.html'] : [rel, rel + '.html', rel + '/index.html'];
  for (const t of tries) {
    const p = path.join(root, t);
    if (inside(p) && isFile(p)) return serveFile(res, p);
  }
  // The 200.html of the folder of a 端 the address is in, or else the site's.
  const first = rel.split('/')[0];
  const fallback = path.join(root, !end && rel.includes('/') && isDir(path.join(root, first)) ? first : '', '200.html');
  if (inside(fallback) && isFile(fallback)) return serveFile(res, fallback);
  const missing = [path.join(root, '404.html'), path.join(SITE, '404.html')].find(isFile);
  if (missing) return serveFile(res, missing, 404);
  send(res, 404, 'Not found');
}
// An upload as the harness sent it: only a name it gave (`<32 hex>.<extension>`), and never as a page.
function upload(res, name) {
  const m = /^[0-9a-f]{32}\.([a-z0-9]+)$/.exec(name);
  const kind = m && Object.hasOwn(UPLOADS, m[1]) && UPLOADS[m[1]];
  const file = path.join(SITE, ...UPLOAD_URL.split('/').filter(Boolean), name);
  if (!kind || !isFile(file)) return send(res, 404, { error: '文件不存在：请检查 /uploads/ 后面的文件名。' });
  const headers = { 'content-type': kind, 'cache-control': 'public, max-age=31536000, immutable', 'x-content-type-options': 'nosniff' };
  if (kind === 'application/pdf' || kind === 'application/octet-stream') headers['content-disposition'] = 'attachment';
  res.writeHead(200, headers);
  res.end(fs.readFileSync(file));
}

// Runs, one at a time; the pages and files do not wait for them.
let line = Promise.resolve();
const PORTS = new Map();
// The site (`end` ''), or a wrapped 端 at the root of its own port.
const handler = (end) => (req, res) => {
  for (const [name, value] of Object.entries(DEFAULTS)) res.setHeader(name, value);
  answer(req, res, end).catch((e) => { console.error(e); if (!res.headersSent) send(res, 500, { error: FAILED }); });
};

// The request body, up to `max` bytes; null when it is larger: what comes past that is read and dropped, never kept.
function body(req, max) {
  return new Promise((done, fail) => {
    const chunks = [];
    let size = 0, over = Number(req.headers['content-length']) > max;
    req.on('data', (c) => {
      size += c.length;
      over ||= size > max;
      if (!over) chunks.push(c);
    });
    req.on('end', () => done(over ? null : Buffer.concat(chunks)));
    req.on('error', fail);
  });
}

// `%xx` decoded where it is one, as the harness's shield decodes an address (anything else kept as it is).
const loose = (s) => s.replace(/%([0-9a-fA-F]{2})/g, (_, h) => String.fromCharCode(parseInt(h, 16)));

async function answer(req, res, end) {
  // The harness's shield refuses an address that climbs out of its folder before anything looks at it.
  if (/\.\.[/\\]|\0/.test(loose(loose(req.url)))) return send(res, 403, '已拒绝访问。\nAccess refused.');
  const url = new URL(req.url, 'http://localhost');
  const segs = url.pathname.split('/').filter(Boolean);
  // A route takes the parts of its address as data, decoded, as the harness does (`/api/x/a%2Fb` gives `a/b`).
  const routed = route(req.method, url.pathname);
  // Elsewhere each part is what the files and the function lookup see. One that does not decode, holds a slash, a
  // backslash or a NUL, or is `.` or `..`, would step out of their rules: refused (the harness refuses a `%` in a
  // file's name, so none of these reached anything there).
  const parts = segs.map((s) => { try { return decodeURIComponent(s); } catch { return null; } });
  const strange = !routed && parts.some((d) => d === null || /[/\\\0]/.test(d) || d === '.' || d === '..');
  // The back end's folder is reached through its routes only.
  const hidden = parts[0]?.toLowerCase() === '_server';
  const own = end ? [end, ...parts] : parts;
  const file = routed || strange || hidden ? null : fnFile(own);
  const found = hidden ? null : routed ?? (file ? { file, params: {} } : null);
  // Only a function's address takes the body, as in the harness: anywhere else it is read to its end and dropped.
  const bytes = await body(req, found ? MAX_BODY : 0);
  if (strange || hidden) return send(res, 404, '没有这个页面。');
  const reading = req.method === 'GET' || req.method === 'HEAD';
  if (!end && reading && WRAPPED.includes(segs[0]) && segs[1] !== '_fn') {
    const host = String(req.headers.host || 'localhost').replace(/:\d+$/, '');
    res.writeHead(302, { location: `http://${host}:${PORTS.get(segs[0])}/${segs.slice(1).join('/')}${url.search}` });
    return res.end();
  }
  if (reading && url.pathname.startsWith(UPLOAD_URL)) return upload(res, url.pathname.slice(UPLOAD_URL.length));
  if (!found) {
    if (own.includes('_fn')) return send(res, 404, { error: '没有这个功能。' });
    if (reading) return staticFile(res, url.pathname, end);
    return send(res, 405, { error: 'Method not allowed' });
  }
  if (found.route?.stream || found.route?.socket) return send(res, 501, { error: 'standalone/server.mjs 不提供事件流和 WebSocket：见这个文件的开头。' });
  if (!bytes) return send(res, 413, { error: `请求体太大：最多 ${MAX_BODY / 1048576} MB。` });
  const type = String(req.headers['content-type'] || '').toLowerCase();
  // A body that is not UTF-8 is no text: `req.body` null, `req.raw` empty (HOST-API.md).
  let text = null;
  try { text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes); } catch {}
  let parsed = null;
  if (text) {
    if (type.startsWith('application/x-www-form-urlencoded')) parsed = Object.fromEntries(new URLSearchParams(text));
    else if (type.includes('json') || !type) { try { parsed = JSON.parse(text); } catch { parsed = null; } }
    else parsed = text;
  }
  const headers = {};
  for (const [name, value] of Object.entries(req.headers)) headers[name] = Array.isArray(value) ? value.join(', ') : value;
  const cookies = Object.fromEntries(String(req.headers.cookie || '').split(';').map((c) => c.trim().split('=')).filter(([n]) => n).map(([n, ...v]) => [n, v.join('=')]));
  const run = {
    // Called through a route, `req.path` is the function's own address, as the harness gave it (HOST-API.md).
    method: req.method, path: found.route ? `/_server/_fn/${found.route.fn}` : `/${(end ? [end, ...segs] : segs).join('/')}`, query: Object.fromEntries(url.searchParams), body: parsed, member: null, headers, cookies, files: [], raw: text ?? '',
    ip: req.socket.remoteAddress, timer: false, assistant: false, params: found.params, wait: null, turn: null,
  };
  const target = found.file ?? code(found.route.fn);
  const job = line.then(() => call(target, run, bytes, Number(found.route?.time_ms) > 0 ? Number(found.route.time_ms) : TIME_MS));
  line = job.then((j) => j.gone, () => null);
  const out = await (await job).answered;
  if (!out) return send(res, 500, { error: FAILED });
  res.writeHead(out.status, { 'cache-control': 'no-store', ...out.headers });
  res.end(req.method === 'HEAD' ? undefined : out.bytes);
}

if (process.argv[2] !== '--run') {
  const ends = ['', ...WRAPPED];
  const servers = ends.map((end) => http.createServer(handler(end)));
  try {
    await Promise.all(servers.map((s, i) => new Promise((done, fail) => s.once('error', fail).listen(PORT === 0 ? 0 : PORT + i, HOST, done))));
  } catch (e) {
    console.error(`没能在 ${HOST}:${e.port ?? PORT} 上听：${e.code === 'EADDRINUSE' ? '这个端口已经有别的程序在用了，换一个端口（node standalone/server.mjs <端口>）。' : e.message}`);
    process.exit(1);
  }
  ends.forEach((end, i) => PORTS.set(end, servers[i].address().port));
  fill();
  for (const end of WRAPPED) console.log(`${end}: http://localhost:${PORTS.get(end)}`);
  console.log(`http://localhost:${PORTS.get('')}`);
} else {
  await runOne();
}
