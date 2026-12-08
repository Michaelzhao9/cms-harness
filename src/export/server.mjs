// A reference back end for a system taken out of CMS Harness. Needs Node 22.13 or later and nothing else (no npm):
//
//     node standalone/server.mjs [port]          (port: 8080, or $PORT; it listens on 127.0.0.1, or on $HOST)
//
// What it does:
// - Serves `site/` as the harness served the site: `/a` is `a.html` or `a/index.html`, `/a/` is `a/index.html`,
//   `/a.css` is that file. With no file there, an address whose last part has no `.` is answered by the `200.html`
//   of its 端 (or of the site) when there is one; a file that is not there by a few words; anything else by
//   `404.html` with 404. A picture a Next.js page asks its image optimizer for (`/_next/image?url=/a.png&w=640`) is
//   that picture, as it is.
// - Serves the uploads as the harness sent them (`UPLOADS`): a picture, a sound or a video as what it is; a PDF and
//   any other file only as a download, so a visitor's file never acts as a page of the site.
// - A front end wrapped into a 端 as it came (`system.json`'s `as_is`) was built for the root of an address: each is
//   answered at the root of a port of its own, the ones after the site's, printed at start. On the site's port,
//   `/<端>/…` is sent there.
// - Answers the addresses of `back-end/_server/routes.json`, and `/_fn/<name>` and `/<端>/_fn/<name>`, by running the
//   function files under `back-end/` with the host API of `HOST-API.md`: `sql`, `sql.one`, `sql.run`, `sql.many` on
//   `data/app.db`; `db.query`, `db.get`, `db.create`, `db.update`, `db.delete` on `data/collections.db` (on the
//   collections' tables in `data/app.db` where the system's content was in its own database); `reply`;
//   `crypto.*`; `console.*`. Only the addresses the harness answered: a route's function (`back-end/_server/_fn/`)
//   and a module (a name, or a folder below `_fn`, beginning with `_`) have none of their own.
// - One run is one transaction over both files, undone when the run throws, replies with a status of 400 or more,
//   gives an answer that cannot be sent (checked as the harness checks it), or runs past its time. Runs go one at a
//   time, in the order they came, to a process of their own (4 more are kept ready). Each has a context of its own
//   there (`vm`), as in the harness: its own globals and built-ins, its own copy of the function file and of what it
//   imports, and the harness's globals, name for name (`prelude`; README.md names the few that differ), not Node's.
//   That keeps honest runs apart, and mistakes, and what a run leaves going; it is no wall against code written to
//   get out (`vm` is none), as the function code is the owner's own. A run process that sends what the server does
//   not expect is replaced, and the server goes on.
//
// Its guards, at the top of the file: what `back-end/_server/server.json` says, else the harness's own defaults.
// - `TIME_MS` (a route's `time_ms` for its function): a run still going then is undone and answered 500. One that
//   never lets go (a loop that never waits, one long SQL statement) is ended `GRACE_MS` later.
// - `MEMORY_MB`: a run's script gets the harness's 32 MB (one more in a process kept ready), and six times its
//   request body more, as in the harness; one that needs more ends its process, is undone and answered 500, and the
//   server and the runs after it go on. The limit is the process's: room for the run and for up to `KEEP_MB` that
//   the process may hold between runs, so a run that finds it holding less gets up to that much more than in the
//   harness, never less. A run with a larger body gets a process of its own. Byte buffers (`ArrayBuffer`) are kept
//   outside that limit in Node: only the time limit stops them, and a loop can take some gigabytes a second.
// - A run's process ends with the server: when the server alone is killed (`kill -9 <pid>`), a thread in each of
//   them sees it within a tenth of a second and ends it, so a run busy in a loop does not go on holding the database.
//   On Linux and macOS: on Windows a process keeps its parent's number after the parent ends, and the thread sees
//   nothing there (end the run processes too).
// - `MAX_BODY`: a function takes a request body up to it; a larger one is answered 413. Elsewhere a body is read to
//   its end and dropped, as the harness does not look at it.
// - An address that climbs out of its folder (`../`, encoded once or twice) is refused (403), as the harness's
//   shield refuses it.
// - A failure nobody waits for (a rejected promise no one awaits) is logged; it does not end the run.
// - A run that never began goes to the next process, whatever ended the one it waited on. Run processes that cannot
//   start (a database that will not open) are tried `START_TRIES` times, each later than the last; then the function
//   addresses answer 503 and one line says why, until the next request tries again.
// - A port it cannot listen on ends it, saying which.
//
// What it does not do (each throws, or is said below):
// - Members: no sign-in, no `members.*`, every 端 open to anyone (`INTERFACE.md` says who the harness let in): it
//   listens on this machine alone unless `$HOST` says otherwise. The passwords in `data/people.json` are Argon2id
//   hashes, which Node 22 cannot check without a package. Members' own files (`data/member-files/`) are not served.
// - The content API (`/api/v1/…`: lists, records, changes, search, writes, uploads) stayed with the harness:
//   `CONTENT-API.md` says what to answer. Here its addresses are pages that are not there (a write: 405).
// - `signal` is dropped (there are no event streams, sockets or Socket.IO here: their routes answer 501; a
//   Socket.IO route's is a request with `EIO` in its query at its path, as in the harness), `notify` is logged.
// - `files.*`, `waits.*`, `ai.*`, `secrets.*`, `services.*`, `qr.svg`: the services and secrets stayed with the
//   harness (`system.json` names them).
// - Timers and routines do not run. Data-call limits are not enforced. The rest of the harness's shield (limits per
//   client, refusing other requests shaped like an attack, crawlers taking pages in bulk) stayed with the harness.
// - `db.*`: filters `eq ne gt gte lt lte in null contains`, `sort`, `limit`, `offset`, `total`; no `search`, no
//   `aggregate`, no access rules (`RULES.md`), no slugs for new records. What a function writes is checked as the
//   harness checks it (type, options, dates, required fields, defaults, relations, picture paths and that the file
//   is there); a unique field is held by its UNIQUE index on the collection's table. Rich text is kept only as plain
//   text: one with markup (`<`, `>`, `&`, a carriage return, a no-break space, a U+FEFF first) fails the run, as
//   there is nothing here to clean it with as the harness does. A filter or sort on a field without an index is not
//   refused (`CONTENT-API.md` says what the harness checked). An integer past 2^53 comes as the nearest number, as
//   in the harness. A number given to `sql` or `db.*` is bound as the harness binds it (`param`): a whole number
//   within 64 bits as an integer (past 2^53 it already is the nearest number, bound as that integer), any other as a
//   real. A statement that undoes the run's transaction (`INSERT OR ROLLBACK`) ends the run there, as in the harness:
//   nothing after it is written, and it is answered 500.
// - Not as the harness: a multipart body is not taken apart (`req.files` is always empty, `req.body` is its text);
//   `req.ip` is the address that connected (a proxy's, behind one); a cookie's value keeps its quotes; a site with
//   no `404.html` of its own has the harness's not-found page as one, which its own address (`/404.html`, `/404`)
//   answers with 200, where the harness answered 404; a run has `setTimeout` and `clearTimeout` (ended with it),
//   which the harness has not; `import * as x` gives a frozen object, not a module namespace; a file's top has an
//   `arguments` of its own; in TypeScript an import used only as a type needs `import type` (the harness elides it
//   by itself), and what is more than types (`constructor(public x: number)`) is written out on Node 22 to 25, so
//   an error's line may be another, and fails from Node 26 on; some numbers come out of the harness one step off in
//   their last digit (its JSON reading rounds: `9.999999999999999e-6` is `0.00001` there), here not; two `export *` giving one name with one value keep
//   it (a module keeps it only when it is one binding); a real made text by SQLite (`'' || 1e300`) may have more digits (Node's SQLite is newer). Timing: the grace (`GRACE_MS`) is counted on the server's clock, so a run begun while the server was
//   busy for over a second (taking a very large body apart) can be ended as one that never lets go; runs that come
//   while a process is being replaced may go before ones that waited on it; what a process has read of its queue
//   counts as what it holds. A large body waiting costs the server about seven times its size: a front server should
//   hold how many large uploads come at once. On the
//   site's port `/<端>/…` is sent to `http://<host>:<its port>/`: behind a proxy that opens one port, have the proxy
//   send each 端's address to its port.

import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fork, spawnSync } from 'node:child_process';
import { Worker } from 'node:worker_threads';
import vm from 'node:vm';
import v8 from 'node:v8';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire, stripTypeScriptTypes } from 'node:module';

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
// In a run's process: one connection, the system's own tables in `main`, the collections attached as `content`
// (or in `main` too, `C`, where the system's content was in its own database and there is no `data/collections.db`);
// the collections' definitions.
let db, defs, C = 'content';
// Every integer read exactly, then given as a number: one past 2^53 as the nearest, as the harness's engine gives it.
const prep = (text) => { const st = db.prepare(text); st.setReadBigInts(true); return st; };
const num = (v) => (typeof v === 'bigint' ? Number(v) : v);

const q = (name) => `"${String(name).replaceAll('"', '""')}"`;
const now = () => new Date().toISOString().replace(/\.\d+Z$/, 'Z');

// The collections' definitions, as they are at a run's start: read again when another connection has written to
// `data/collections.db` since (an admin's change, a migration; `data_version`), so a run costs one look.
let defsAt;
function readDefs() {
  let at = null;
  try { at = prep(`PRAGMA ${C}.data_version`).get().data_version; } catch {}
  if (defs && at !== null && at === defsAt) return;
  defsAt = at;
  defs = new Map();
  try {
    for (const r of prep(`SELECT name, definition FROM ${C}._collections`).all()) defs.set(r.name, JSON.parse(r.definition));
  } catch {}
}

// JSON as the harness writes it, which holds every value as JSON on its way (`serde_json`): what a run is given
// (its request, what a host call returns) and its answer. An object's keys in the order of their UTF-8 bytes
// (`{"B":…,"a":…,"é":…}`); a number with its exponent where the harness writes one: a whole number whose digits, as
// JavaScript writes them, are past 64 bits (`1.8446744073709552e+19`; `-(2 ** 63)` is written
// `-9223372036854776000`, past the least 64-bit integer), and one from 1e-6 to below 1e-5 (`2.5e-6`).
// JavaScript's order is a UTF-16 one, the same as UTF-8's but where a key has a character from U+D800 on.
const bytewise = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));
const sortKeys = (keys) => (keys.some((k) => /[\ud800-\uffff]/.test(k)) ? keys.sort(bytewise) : keys.sort());
function ordered(v) {
  if (v && typeof v.toJSON === 'function') v = v.toJSON();
  if (Array.isArray(v)) return `[${v.map((x) => ordered(x) ?? 'null').join(',')}]`;
  if (v && typeof v === 'object') {
    const parts = [];
    for (const k of sortKeys(Object.keys(v))) {
      const t = ordered(v[k]);
      if (t !== undefined) parts.push(`${JSON.stringify(k)}:${t}`);
    }
    return `{${parts.join(',')}}`;
  }
  if (typeof v === 'number' && ((Number.isInteger(v) && (v >= 2 ** 64 || v <= -(2 ** 63))) || (Math.abs(v) >= 1e-6 && Math.abs(v) < 1e-5))) return v.toExponential();
  return JSON.stringify(v);
}

// The run under way in this process. A host call from any other run's context (a promise or a timer of a run whose
// answer is decided, or of one before it) is refused: it would not be undone, or would land in another run.
let current = null;
const ENDED = '这次运行已经结束了：它后来做的事都不算。';

// A value as SQLite takes it: true and false as 1 and 0, a list or an object as its JSON. A number as the harness
// binds it, which reads it from its JSON (`appdata::param`): written as a whole number that fits in 64 bits, an
// integer (`5`, `-0` as 0, `2 ** 53`); else a real (`0.5`, `1e21`, `2 ** 63`); not finite, null.
function param(v) {
  if (v === undefined || v === null) return null;
  if (typeof v === 'boolean') return v ? 1n : 0n;
  if (typeof v === 'object') return JSON.stringify(v);
  if (typeof v !== 'number') return v;
  const text = JSON.stringify(v);
  if (text === 'null') return null;
  return /^-?\d+$/.test(text) && BigInt(text) >= -(2n ** 63n) && BigInt(text) < 2n ** 63n ? BigInt(text) : v;
}
// The values for a statement's `?`, in order: a list, or nothing (`appdata::values`).
function params(p) {
  if (p === null || p === undefined) return [];
  if (!Array.isArray(p)) throw new Error('sql 的第二个参数要是一个列表：按顺序填进语句里的 ?。');
  return p.map(param);
}
// A row as the harness gives it: a BLOB as how long it is (`<2 字节>`).
const plain = (row) => (row ? Object.fromEntries(Object.entries(row).map(([k, v]) => [k, ArrayBuffer.isView(v) ? `<${v.length} 字节>` : num(v)])) : row);

// sql(text, params): the statement kinds a script may run, one statement at a time, refused and worded as the
// harness refuses them (`appdata::allowed`).
const STATEMENTS = ['select', 'with', 'insert', 'update', 'delete', 'replace'];
function statement(text) {
  const t = String(text).trim().replace(/;+$/, '').trim();
  if (!STATEMENTS.includes(t.split(/[^A-Za-z]/)[0].toLowerCase())) throw new Error(`sql 只能读和改数据（${STATEMENTS.join('、')}）：建表、改表结构要写成迁移，放在 _server/migrations/ 下面，发布时生效。`);
  // One statement: a `;` with something after it, outside quotes, is a second.
  let quote = null, ended = false;
  for (const c of t) {
    if (quote) quote = c === quote ? null : quote;
    else if (c === "'" || c === '"' || c === '`') quote = c;
    else if (c === ';') ended = true;
    else if (ended && /\S/u.test(c)) throw new Error('sql 一次只能有一条语句。');
  }
  const lower = t.replace(/[A-Z]/g, (c) => c.toLowerCase());
  if (['attach ', 'detach ', 'pragma ', 'load_extension'].some((w) => lower.includes(w)) || /(^|[^a-z0-9_])_hc_/.test(lower)) throw new Error('sql 不能连别的数据库、改设置，也不能碰 harness 自己的表（_hc_ 开头的：迁移记录 _hc_migrations、手动改动的记录 _hc_history）。');
  if (lower.includes('u&"')) throw new Error('sql 里的名字不能写成 U&"…"（Unicode 转义）：直接写表名和列名。');
  return t;
}
// A statement's values as SQLite numbers them (`sqlite3_bind_parameter_count`, `_name`): `?` the next, `?N` the N-th,
// each `:a`, `@a`, `$a` the next the first time it comes; not in quotes, comments or a name (`a$b`). The harness binds
// a list by number whatever the names and refuses any other count; Node would bind the missing ones as NULL, and
// binds a list only to the values without a `:`, `@` or `$` name, so those go by name.
const PARAMS = /'(?:[^']|'')*'|"(?:[^"]|"")*"|`(?:[^`]|``)*`|\[[^\]]*\]|--[^\n]*|\/\*[\s\S]*?(?:\*\/|$)|[\p{L}_][\p{L}\p{N}_$]*|\?(\d*)|([:@$][\p{L}\p{N}_$]+)/gu;
function slots(t) {
  let count = 0;
  const names = new Map(), seen = new Set();
  for (const m of t.matchAll(PARAMS)) {
    if (m[1] === '') count += 1;
    else if (m[1] !== undefined) count = Math.max(count, Number(m[1]));
    else if (m[2] && !seen.has(m[2])) {
      seen.add(m[2]);
      names.set(++count, m[2]);
    }
  }
  return { count, names };
}
const MAX_ROWS = 1000, MAX_MANY = 10_000;
function sqlCall(text, p, want) {
  const t = statement(text), args = params(p);
  const call = (method) => {
    try {
      const st = prep(t), { count, names } = slots(t);
      if (count !== args.length) throw new Error(`Wrong number of parameters passed to query. Got ${args.length}, needed ${count}`);
      if (!names.size) return st[method](...args);
      const named = {}, rest = [];
      args.forEach((v, i) => (names.has(i + 1) ? (named[names.get(i + 1)] = v) : rest.push(v)));
      return st[method](named, ...rest);
    } catch (e) {
      // A statement that ended the run's transaction (`INSERT OR ROLLBACK` on a conflict, a trigger's
      // `RAISE(ROLLBACK)`) ends the run, as in the harness: nothing after it is written on its own.
      if (current && !current.ended && gone()) throw new Error((current.ended = ROLLED_BACK));
      throw new Error(`sql 没有运行成功：${e.message}`);
    }
  };
  if (want === 'run') {
    const r = call('run');
    return { changes: Number(r.changes), last_id: Number(r.lastInsertRowid) };
  }
  if (want === 'one') return plain(call('get')) ?? null;
  const rows = call('all');
  if (rows.length > MAX_ROWS) throw new Error(`sql 一次最多返回 ${MAX_ROWS} 行：加上 LIMIT，分几次取。`);
  return rows.map(plain);
}
// Whether the run's transaction is gone, asked after a statement failed: `BEGIN` is refused inside a transaction;
// outside one it opens one, let go at once.
function gone() {
  try { db.exec('BEGIN'); } catch { return false; }
  db.exec('ROLLBACK');
  return true;
}
const ROLLED_BACK = '这次运行的数据改动被一条语句整个撤回了（比如 OR ROLLBACK），这次运行不再写任何东西。';
const sql = Object.freeze(Object.assign((text, p) => sqlCall(text, p, 'all'), {
  one: (text, p) => sqlCall(text, p, 'one'),
  run: (text, p) => sqlCall(text, p, 'run'),
  many: (text, rows) => {
    statement(text);
    if (!Array.isArray(rows)) throw new Error('sql.many 的第二个参数要是一个列表，每一项是一行的值（也是一个列表）。');
    if (rows.length > MAX_MANY) throw new Error(`sql.many 一次最多 ${MAX_MANY} 行：分几次写。`);
    rows.forEach((row, i) => { try { params(row); } catch (e) { throw new Error(`第 ${i + 1} 行：${e.message}`); } });
    db.exec('SAVEPOINT many');
    let changes = 0, last = null;
    for (const [i, row] of rows.entries()) {
      try {
        const r = sqlCall(text, row, 'run');
        changes += r.changes;
        last = r.last_id;
      } catch (e) {
        if (!current?.ended) db.exec('ROLLBACK TO many; RELEASE many');
        throw new Error(`第 ${i + 1} 行：${e.message}`);
      }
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
      if (!defs.has(f.target) || !prep(`SELECT 1 FROM ${C}.${q(f.target)} WHERE id = ?`).get(id)) throw new Error(`“${f.title}”选的内容不存在。`);
    }
  }
  return Object.fromEntries(Object.entries(out).map(([k, v]) => [k, param(v)]));
}
const count = (collection, filter = '', args = []) => num(prep(`SELECT count(*) AS n FROM ${C}.${q(collection)} ${filter}`).get(...args).n);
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
    const rows = prep(`SELECT * FROM ${C}.${q(collection)} ${owner} ORDER BY ${order} LIMIT ? OFFSET ?`).all(...args, limit + 1, offset);
    const items = rows.slice(0, limit).map((r) => record(d, r));
    if (o.total === false) return { items, more: rows.length > limit };
    const total = count(collection, owner, args);
    return { items, total, more: offset + items.length < total };
  },
  get(collection, id) {
    const d = def(collection);
    return record(d, prep(`SELECT * FROM ${C}.${q(collection)} WHERE id = ?`).get(Number(id)));
  },
  create(collection, data, opts) {
    const d = def(collection);
    const list = Array.isArray(data) ? data : [data];
    if (d.single && (list.length > 1 || count(collection) > 0)) throw new Error(`集合“${collection}”是单例集合，只能有一条记录：已经有了就用 db.update 改它。`);
    const one = (item) => {
      const cols = columns(d, item);
      // The harness numbers every collection's records as one, never giving a number twice (`_ids`): past what a
      // row added to a table by itself (`sql`, another program) took, and every table's own numbering then past it.
      const id = num(prep(`UPDATE ${C}._ids SET next = max(next, coalesce((SELECT max(seq) FROM ${C}.sqlite_sequence WHERE name IN (SELECT name FROM ${C}._collections)), 0) + 1) + 1 RETURNING next - 1 AS id`).get().id);
      prep(`UPDATE ${C}.sqlite_sequence SET seq = (SELECT next - 1 FROM ${C}._ids) WHERE seq < (SELECT next - 1 FROM ${C}._ids) AND name IN (SELECT name FROM ${C}._collections)`).run();
      const names = ['id', ...Object.keys(cols), '_owner', '_version', '_submitted_at', '_updated_at'];
      const values = [id, ...Object.values(cols), opts?.owner ?? null, 0, now(), now()];
      prep(`INSERT INTO ${C}.${q(collection)}(${names.map(q).join(', ')}) VALUES (${names.map(() => '?').join(', ')})`).run(...values);
      return id;
    };
    return Array.isArray(data) ? data.map(one) : one(data);
  },
  update(collection, id, data, opts) {
    const d = def(collection);
    const old = prep(`SELECT * FROM ${C}.${q(collection)} WHERE id = ?`).get(Number(id));
    if (!old) throw new Error(`集合“${collection}”里没有线上的记录 ${id}。`);
    if (opts?.version !== undefined && opts?.version !== null && Number(opts.version) !== Number(old._version)) throw new Error(`记录 ${id} 已经被别人改过了（现在是第 ${old._version} 版）：重新读一次再改。`);
    const cols = columns(d, data, record(d, old));
    const sets = [...Object.keys(cols).map((c) => `${q(c)} = ?`), '_version = _version + 1', '_updated_at = ?'];
    prep(`UPDATE ${C}.${q(collection)} SET ${sets.join(', ')} WHERE id = ?`).run(...Object.values(cols), now(), Number(id));
    return Number(id);
  },
  delete(collection, id) {
    def(collection);
    const done = prep(`DELETE FROM ${C}.${q(collection)} WHERE id = ?`).run(Number(id));
    if (!Number(done.changes)) throw new Error(`集合“${collection}”里没有线上的记录 ${id}。`);
    return Number(id);
  },
});

// The host API (HOST-API.md), as a run's context has it. This function's text is compiled once and run in every
// run's context, so it refers to nothing of this file: `host` answers its calls with text, `bytes` gives the
// request's bytes and `clock` the time, the only ways out, held here and never handed to a script. What crosses
// is text, numbers and copies made in the context: no object, error or function of this process reaches a script
// in the ordinary course, so a run leaves nothing on one for the next. The context keeps honest runs apart (and
// mistakes, and what a run leaves going); it is not a wall against code written to get out of it, which `vm` is
// not: the function code is the owner's own (README.md says so).
function prelude(host, bytes, clock, origin) {
  'use strict';
  // Taken before any script can replace them; and a call out that fails out there (the stack running out on the
  // way) comes back as an error of the run's own.
  const apply = Reflect.apply, U8 = Uint8Array, setBytes = Uint8Array.prototype.set;
  const outside = (f, a, b) => { try { return f(a, b); } catch { throw new RangeError('Maximum call stack size exceeded'); } };
  // A run's globals are the harness's, name for name (a test holds the two lists together): what Node's context has
  // beside them is taken away (`Intl`, `WebAssembly`, and `Atomics.waitAsync`, by which a promise of one run could
  // settle in the next run's time), and the harness's that JavaScript has not are made below.
  const HARNESS = new Set(('AggregateError Array ArrayBuffer AsyncDisposableStack Atomics BigInt BigInt64Array BigUint64Array Boolean DataView Date DisposableStack Error '
    + 'EvalError FinalizationRegistry Float16Array Float32Array Float64Array Function Infinity Int16Array Int32Array Int8Array InternalError Iterator JSON Map Math NaN Number '
    + 'Object Promise Proxy RangeError ReferenceError Reflect RegExp Set SharedArrayBuffer String SuppressedError Symbol SyntaxError TypeError URIError Uint16Array '
    + 'Uint32Array Uint8Array Uint8ClampedArray WeakMap WeakRef WeakSet console decodeURI decodeURIComponent encodeURI encodeURIComponent escape eval globalThis isFinite '
    + 'isNaN parseFloat parseInt undefined unescape').split(' '));
  for (const name of Object.getOwnPropertyNames(globalThis)) if (!HARNESS.has(name)) delete globalThis[name];
  delete Atomics.waitAsync;
  const call = (op, ...args) => {
    const r = JSON.parse(outside(host, op, JSON.stringify(args)));
    if ('error' in r) throw new Error(r.error);
    return r.ok;
  };
  const no = (what) => () => { throw new Error(`standalone/server.mjs 不提供 ${what}：见这个文件的开头。`); };
  const why = (e) => { try { return String(e?.stack ?? e); } catch { return '（说不出来的错误）'; } };
  const line = (error) => (...parts) => call('log', parts.map((p) => (typeof p === 'string' ? p : p instanceof Error ? why(p) : JSON.stringify(p))).join(' '), error);
  const made = new WeakSet();
  const timers = new Map();
  Object.assign(globalThis, {
    db: Object.freeze({
      query: (collection, options) => call('query', collection, options ?? {}),
      get: (collection, id) => call('get', collection, id),
      create: (collection, data, opts) => call('create', collection, data, opts ?? null),
      update: (collection, id, data, opts) => call('update', collection, id, data, opts ?? null),
      delete: (collection, id) => call('delete', collection, id),
      aggregate: no('db.aggregate'),
    }),
    sql: Object.freeze(Object.assign((text, params) => call('sql', text, params, 'all'), {
      one: (text, params) => call('sql', text, params, 'one'),
      run: (text, params) => call('sql', text, params, 'run'),
      many: (text, rows) => call('sql', text, rows, 'many'),
    })),
    reply: (status, body, options) => { const r = { status, body, headers: options?.headers ?? null }; made.add(r); return r; },
    signal: () => null,
    notify: (text) => call('notify', text),
    members: new Proxy({}, { get: (_, name) => no(`members.${String(name)}`) }),
    files: Object.freeze({ text: no('files.text'), save: no('files.save') }),
    waits: Object.freeze({ set: no('waits.set'), stop: no('waits.stop'), get: no('waits.get') }),
    ai: Object.freeze({ say: no('ai.say'), decide: no('ai.decide'), stop: no('ai.stop'), reset: no('ai.reset') }),
    secrets: Object.freeze({ get: no('secrets.get'), set: no('secrets.set') }),
    services: Object.freeze({ call: no('services.call'), hmac: no('services.hmac'), sign: no('services.sign'), verify: no('services.verify') }),
    qr: Object.freeze({ svg: no('qr.svg') }),
    socket: Object.freeze({ join: no('socket.join'), leave: no('socket.leave'), emit: no('socket.emit') }),
    rooms: Object.freeze({ size: no('rooms.size') }),
    crypto: Object.freeze({
      randomUUID: () => call('crypto', 'uuid'),
      random: (n) => call('crypto', 'random', n),
      sha256: (text) => call('crypto', 'sha256', text),
      hmac: (key, text) => call('crypto', 'hmac', key, text),
      equal: (a, b) => call('crypto', 'equal', a, b),
    }),
    console: Object.freeze({ log: line(false), info: line(false), warn: line(true), error: line(true) }),
    // ponytail: setTimeout and clearTimeout alone of Node's timers (the harness has none), ended with the run.
    setTimeout: (fn, ms, ...args) => { const id = call('timer', Number(ms) || 0); timers.set(id, () => fn(...args)); return id; },
    clearTimeout: (id) => { timers.delete(id); },
  });
  // The harness's four that JavaScript has not, as it has them (only `performance` enumerable).
  const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  const notBase64 = () => new Error('atob 收到的不是 base64，btoa 只收每个字符都在 U+00FF 以内的文字。');
  const four = {
    btoa: (s) => {
      s = String(s);
      let out = '';
      for (let i = 0; i < s.length; i += 3) {
        const a = s.charCodeAt(i), b = s.charCodeAt(i + 1), c = s.charCodeAt(i + 2);
        if (a > 255 || b > 255 || c > 255) throw notBase64();
        const n = (a << 16) | ((b || 0) << 8) | (c || 0);
        out += B64[n >> 18] + B64[(n >> 12) & 63] + (i + 1 < s.length ? B64[(n >> 6) & 63] : '=') + (i + 2 < s.length ? B64[n & 63] : '=');
      }
      return out;
    },
    // As the web's (forgiving-base64): spaces dropped, the `=` at the end optional.
    atob: (s) => {
      s = String(s).replace(/[\t\n\f\r ]/g, '');
      if (s.length % 4 === 0) s = s.replace(/={1,2}$/, '');
      if (s.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(s)) throw notBase64();
      let out = '', n = 0, bits = 0;
      for (const ch of s) {
        n = (n << 6) | B64.indexOf(ch);
        bits += 6;
        if (bits >= 8) out += String.fromCharCode((n >> (bits -= 8)) & 255);
      }
      return out;
    },
    queueMicrotask: (fn) => {
      if (typeof fn !== 'function') throw new TypeError('not a function');
      Promise.resolve().then(() => fn());
    },
    performance: { now: () => outside(clock), timeOrigin: origin },
  };
  for (const [name, value] of Object.entries(four)) Object.defineProperty(globalThis, name, { value, writable: true, configurable: true, enumerable: name === 'performance' });
  return {
    fire(id) {
      const f = timers.get(id);
      timers.delete(id);
      try { f?.(); } catch (e) { line(true)('一个定时器里的函数出错了：', why(e)); }
    },
    // A function file made a script (`scriptOf`): run with the exports of what it imports, in the order it names
    // them, it gives its own.
    evaluate(fn, given, names) {
      // Its own copies of the lists, and only their places: nothing of this process through `__hc`.
      const deps = [...given], specs = [...names];
      const at = (i) => {
        if (!Number.isInteger(i) || i < 0 || i >= deps.length) throw new SyntaxError('__hc 只给这个文件引入的文件。');
        return deps[i];
      };
      const get = (i, name) => {
        if (!(name in at(i))) throw new SyntaxError(`“${specs[i]}”没有导出“${name}”。`);
        return deps[i][name];
      };
      const done = (own, stars) => {
        const made = Object.defineProperties(Object.create(null), Object.getOwnPropertyDescriptors(own));
        // A name two `export *` give as different things is left out, as a module leaves it out.
        const from = new Map();
        for (const i of stars) {
          for (const k of Object.keys(at(i))) {
            if (k === 'default' || k in made) continue;
            const j = from.get(k);
            from.set(k, j === undefined ? i : j >= 0 && j !== i && deps[j][k] !== deps[i][k] ? -1 : j);
          }
        }
        for (const [k, i] of from) if (i >= 0) Object.defineProperty(made, k, { enumerable: true, get: () => deps[i][k] });
        return Object.freeze(made);
      };
      return fn(Object.freeze({ get, ns: at, done }));
    },
    // The run: its request as text, its answer to `done` as text (a reply's binary body beside it), or why it failed.
    go(handler, text, done) {
      const req = JSON.parse(text);
      req.bytes = () => { const from = outside(bytes), copy = new U8(from.length); apply(setBytes, copy, [from]); return copy; };
      new Promise((ok) => ok(handler(req))).then((r) => {
        if (!(r && typeof r === 'object' && made.has(r))) return done(JSON.stringify({ value: r }), null);
        const body = r.body, bin = body instanceof ArrayBuffer || ArrayBuffer.isView(body);
        done(JSON.stringify({ reply: { status: r.status, headers: r.headers, body: bin ? null : body } }), bin ? new Uint8Array(body.buffer ?? body, body.byteOffset ?? 0, body.byteLength) : null);
      }).catch((e) => done(null, null, why(e)));
    },
  };
}
const PRELUDE = new vm.Script(`(${prelude})`);

// What a run's context asks of this process, by name; each answered while that run is the one under way.
const OPS = {
  sql: (text, p, want) => (want === 'many' ? sql.many(text, p) : sqlCall(text, p, want)),
  query: (...a) => dbApi.query(...a),
  get: (...a) => dbApi.get(...a),
  create: (...a) => dbApi.create(...a),
  update: (...a) => dbApi.update(...a),
  delete: (...a) => dbApi.delete(...a),
  notify: (text) => console.log(`[notify] ${text}`),
  log: (text, error) => (error ? console.error : console.log)(text),
  crypto: (kind, a, b) => {
    const h = (s) => crypto.createHash('sha256').update(String(s)).digest();
    if (kind === 'uuid') return crypto.randomUUID();
    if (kind === 'random') return crypto.randomBytes(a).toString('hex');
    if (kind === 'sha256') return h(a).toString('hex');
    if (kind === 'hmac') return crypto.createHmac('sha256', String(a)).update(String(b)).digest('hex');
    return crypto.timingSafeEqual(h(a), h(b));
  },
};
// A run's way to this process, closed into its context alone.
function hostFor(run) {
  return (op, args) => {
    if (current !== run) return JSON.stringify({ error: ENDED });
    // Its transaction ended by a statement: nothing more is written (in the harness, its own database's).
    if (run.ended && ['sql', 'create', 'update', 'delete'].includes(op)) return JSON.stringify({ error: run.ended });
    try {
      const a = JSON.parse(args);
      return ordered({ ok: (op === 'timer' ? later(run, a[0]) : OPS[op](...a)) ?? null });
    } catch (e) {
      return JSON.stringify({ error: String(e?.message ?? e) });
    }
  };
}
// A run's timer: it fires only while that run is under way, and the run's end clears it.
function later(run, ms) {
  const id = ++run.timed;
  const t = setTimeout(() => {
    run.timers.delete(t);
    if (current === run) run.api.fire(id);
  }, ms);
  run.timers.add(t);
  return id;
}

const decode = (s) => { try { return decodeURIComponent(s); } catch { return s; } };
// A route of routes.json that answers `method` at `address`, as the front end asked it.
function route(method, address) {
  const asked = address.split('/').filter(Boolean);
  for (const r of routes) {
    // A Socket.IO route is found by its own rule (`socketio`, below).
    if (r.socketio) continue;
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
// The Socket.IO route a request is for: one with `EIO` in its query, at the route's path or below it.
function socketio(address, query) {
  if (!query.has('EIO') || ['admin', '_hc', 'mcp', '_server'].includes(address.split('/').filter(Boolean)[0])) return null;
  return routes.find((r) => r.socketio && (address === r.path.replace(/\/+$/, '') || address.startsWith(r.path.replace(/\/+$/, '') + '/'))) ?? null;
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
const json = (v) => Buffer.from(ordered(v === undefined ? null : v));
// Whether JSON goes deeper than the harness reads it (`serde_json`: 127 lists or objects in one another). Deeper,
// a request's body is null to the function and a run's answer fails, as there.
function tooDeep(text) {
  let depth = 0, quoted = false;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    if (quoted) {
      if (c === 92) i++;
      else if (c === 34) quoted = false;
    } else if (c === 34) quoted = true;
    else if (c === 91 || c === 123) { if (++depth > 127) return true; }
    else if (c === 93 || c === 125) depth--;
  }
  return false;
}
// `out` is what the prelude's `go` sent: a plain value, or a reply with its binary body (`data`) beside it.
function answerOf({ value, reply: out }, data) {
  if (!out) return { status: 200, headers: { 'content-type': JSON_TYPE }, bytes: json(value) };
  const status = Number.isInteger(out.status) && out.status >= 200 && out.status < 600 ? out.status : 200;
  const bin = data !== null;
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
    const text = (v) => (typeof v === 'string' ? v : ordered(v));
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
    bytes = Buffer.from(data);
    if (!typed) headers['content-type'] = 'application/octet-stream';
  } else if (typeof out.body === 'string' && typed && !typed.includes('json')) {
    bytes = Buffer.from(out.body, 'utf8');
  } else {
    if (!typed) headers['content-type'] = JSON_TYPE;
    bytes = json(out.body);
  }
  return { status, headers, bytes };
}

// The processes runs go to, started ahead. A process, not a thread: one that runs out of memory in a single step, or
// is stuck inside one SQL statement, is ended alone (a thread can take the whole server with it, or never stop). Each
// takes one run at a time, many in its life, every run in a context of its own (`serve`). It is ended, and another
// started, after a run that was stopped at its time or by its memory, or once it holds more than `KEEP_MB`.
// ponytail: 4 kept ready, each at most `SPARE_MB + KEEP_MB` of script memory; reads in parallel would need more.
const SPARES = 4;
// The least room a run has in one, beside what the process holds: the harness's, and a request body of up to 1/6 MB
// (below). A run with a larger body starts a process of its own, ended after it.
const SPARE_MB = MEMORY_MB + 1;
// What a process may hold between runs. A run's context is let go with it; what is left is what Node keeps (its
// compiled scripts), and, without Node's parser (`loadModules`), every run's context, about 150 KB each.
// ponytail: a process holding more than this after a run and a collection is ended, the cheap test of one left unfit.
const KEEP_MB = 16;
// How long past its time a run that never lets go (a loop, one long SQL statement) has before it is ended from here.
// ponytail: a commit that itself takes longer than this is ended halfway and answered 500, though SQLite may have
// kept it; none takes near a second.
const GRACE_MS = 1000;
const spares = [];
// The process taking runs now: the one writer. Runs are sent to it as they come, and it takes them in order, one at
// a time, without waiting for this process between them.
let writer = null;
const fill = () => { while (!down && spares.length < SPARES) spares.push(runner(SPARE_MB + KEEP_MB)); };
// Run processes that ended before they were ready, in a row (a database that will not open, a Node without
// `node:sqlite`): each tried again later than the last, and after `START_TRIES` none, until a request comes. The
// runs waiting meanwhile are answered `DOWN` (503); why is said once.
// ponytail: 3 tries a request, 200 ms then 400 ms apart; a process that is ready again ends it.
const START_TRIES = 3;
const DOWN = Symbol('down');
let unready = 0, down = null, saidDown = null;
// The options of Node's a run process is started with, those this Node takes. A later Node refuses one it no longer
// knows ("bad option"), and no run process would start: the set is tried once at start, in a process that ends at
// once, and when it is refused each is tried alone and the refused ones left out. Without `--expose-internals`
// function files are loaded the slower way (`loadModules`).
// ponytail: `RUN_OPTIONS` (space-separated) takes the place of the set, for the tests that try a Node without one.
const WANTED = process.env.RUN_OPTIONS?.split(' ').filter(Boolean) ?? ['--experimental-vm-modules', '--expose-internals', '--disable-warning=ExperimentalWarning'];
let options = [];
// A probe that could not start at all (no processes left, say) says nothing of the options: taken as accepted.
const takes = (some) => { const r = spawnSync(process.execPath, [...some, '-e', '0'], { stdio: 'ignore' }); return Boolean(r.error) || r.status === 0; };
// How function files are loaded, said once, by the first run process ready: "it got slower after I updated Node"
// has its answer in the log.
let told = false;
function tell(loader) {
  if (told) return;
  told = true;
  const refused = WANTED.filter((o) => !options.includes(o));
  const why = refused.length ? `不接受 ${refused.join('、')}` : '没有自带的解析器（internal/deps/acorn）';
  console.error(loader === 'parser'
    ? `函数文件用 Node 自带的解析器载入（Node ${process.version}）。`
    : loader === 'modules'
      ? `这个 Node（${process.version}）${why}，函数文件改用 vm 的模块载入：慢一些，每跑大约 70 次换一个进程。`
      : `这个 Node（${process.version}）${why}，也没有 vm 的模块：函数都跑不了，请用 Node 22 到 26。`);
}
// A process for runs. It says it is ready once it can take runs (and how it loads function files), 'start' as it
// begins each run and the run's answer in the order they were sent, and 'bye' before it ends itself having started
// nothing more.
function runner(memory) {
  const c = fork(fileURLToPath(import.meta.url), ['--run'], {
    execArgv: [...process.execArgv, `--max-old-space-size=${memory}`, ...options],
    serialization: 'advanced',
  });
  const me = { c, sent: [], ready: false, last: null };
  // What it says, each for the run it is on (by the run's id). Anything else (a message a run's code sent itself)
  // is dropped, said, and the process replaced: the run it was on fails, the runs after it go on.
  c.on('message', (m) => {
    const job = me.sent[0];
    if (m?.ready) {
      me.ready = true;
      unready = 0;
      down = saidDown = null;
      tell(m.ready);
    } else if (typeof m?.broken === 'string') {
      me.broken = m.broken;
    } else if (m === 'bye') {
      if (writer === me) writer = null;
    } else if (job && !job.started && m?.start === job.id) {
      job.started = true;
      clearTimeout(job.timer);
      job.timer = null;
      arm(me);
    } else if (job?.started && m?.id === job.id && anAnswer(m.out)) {
      me.sent.shift();
      clearTimeout(job.timer);
      me.last = job.file;
      job.done(m.out);
      arm(me);
    } else if (!me.stray) {
      me.stray = true;
      console.error(`${job ? path.relative(ROOT, job.file) : '一个运行函数的进程'}：运行的进程发来了一条不该有的消息，丢掉它，换一个进程。`);
      c.kill('SIGKILL');
    }
  });
  c.on('error', (e) => console.error('一次运行出错了：', e));
  // Why a process ended in the middle of a run: V8 aborts it when the run's script is past its memory.
  c.once('exit', (code, signal) => {
    const job = me.sent[0];
    if (job?.started && signal !== 'SIGKILL') console.error(`${path.relative(ROOT, job.file)}：${signal === 'SIGABRT' ? `用掉的内存超过了上限（${memory - KEEP_MB} MB），停下了。` : `运行它的进程意外结束了（${signal ?? code}）。`}`);
  });
  // `close` comes after the last of what it said was read. The run it was on failed, and its transaction went with
  // it; the runs it never started go to the next process, at no cost to them: what ended it (a run of another's
  // stopped at its time, a process holding too much, one killed) was not theirs.
  c.once('close', (code, signal) => {
    if (writer === me) writer = null;
    if (spares.includes(me)) spares.splice(spares.indexOf(me), 1);
    const left = me.sent.splice(0);
    for (const job of left) {
      clearTimeout(job.timer);
      job.timer = null;
    }
    if (left[0]?.started) left.shift().done(null);
    const onward = () => {
      if (down) return left.forEach((job) => job.done(DOWN));
      fill();
      for (const job of left) dispatch(job, job.alone && runner(job.alone));
    };
    if (me.ready) return onward();
    if (++unready < START_TRIES) return setTimeout(onward, 100 * 2 ** unready);
    down = me.broken ?? `进程结束了（${signal ?? code}）`;
    if (saidDown !== down) console.error(`运行函数的进程起不来：${down}。先不再试了，函数的请求回答 503；下一个请求来时再试。`);
    saidDown = down;
    onward();
  });
  return me;
}
// The time limit of the run a process is on now, counted from its 'start': past it and its grace, the process is
// ended. Before its 'start', a process that has answered a run before gets the grace alone to begin it: one that
// does not is still busy with what the run before left going (a promise chain that never ends), and the run goes to
// the next process.
function arm(me) {
  const job = me.sent[0];
  if (!job || job.timer) return;
  job.timer = setTimeout(() => {
    console.error(job.started ? `${path.relative(ROOT, job.file)}：运行超过了 ${job.timeMs} 毫秒，停下了。` : `${path.relative(ROOT, me.last ?? job.file)}：答完以后还在运行，停下了。`);
    me.c.kill('SIGKILL');
  }, job.started || !me.last ? job.timeMs + GRACE_MS : GRACE_MS);
}
// An answer as `answerOf` makes one, or null.
const anAnswer = (out) => out === null || (typeof out === 'object' && Number.isInteger(out.status) && out.headers !== null && typeof out.headers === 'object' && ArrayBuffer.isView(out.bytes));
function dispatch(job, to) {
  if (!to) {
    if (!writer) {
      const at = Math.max(0, spares.findIndex((s) => s.ready));
      writer = spares.splice(at, 1)[0] ?? runner(SPARE_MB + KEEP_MB);
      fill();
    }
    to = writer;
  }
  job.to = to;
  to.sent.push(job);
  job.id ??= crypto.randomUUID();
  to.c.send({ id: job.id, file: job.file, req: job.req, bytes: job.bytes, timeMs: job.timeMs });
  arm(to);
}

// One run (`req` as JSON text): its answer, or null when it failed or was stopped (at its time, or past its memory).
// A run with a larger body than a process ready can take waits for every run before it, and every run after it
// waits for it: a process of its own, ended after it, never writes beside the writer.
const inflight = new Set();
let alone = null;
async function call(file, req, bytes, timeMs) {
  // The harness's room for a run: its own, and the request's body six times over (as text, parsed, as bytes).
  const memory = MEMORY_MB + Math.ceil((6 * bytes.length) / 1048576);
  while (alone) await alone;
  // The run processes would not start: a request tries again.
  if (down) {
    down = null;
    unready = 0;
  }
  const job = { file, req, bytes, timeMs };
  const answered = new Promise((done) => (job.done = done));
  if (memory <= SPARE_MB) {
    inflight.add(answered);
    answered.then(() => inflight.delete(answered));
    dispatch(job);
    return answered;
  }
  let over;
  alone = new Promise((done) => (over = done));
  while (inflight.size) await Promise.all(inflight);
  job.alone = memory + KEEP_MB;
  dispatch(job, runner(job.alone));
  const out = await answered;
  job.to.c.kill('SIGKILL');
  alone = null;
  over();
  return out;
}

// The run's side of `call`: a process that takes runs one at a time, in the order they came. Every run has a context
// of its own (`vm`), as in the harness: its own globals and built-ins (`Array.prototype`, …), its own copy of the
// function file and what it imports, and timers that end with it. The run alone decides whether it is kept: at its
// time (its own timer, or the check before the commit when it was too busy for the timer) it is undone and answered
// null.
async function serve() {
  const queue = [];
  let take = () => {};
  process.on('message', (job) => {
    queue.push(job);
    take();
  });
  // The server gone, nothing waits for this one. One killed alone (`kill -9`) leaves this process running on, and
  // a run busy in a loop or inside one SQL statement never hears of it: a thread of its own sees that its parent is
  // gone and ends it, so that it does not go on holding the database.
  process.on('disconnect', () => process.exit(0));
  new Worker("const { workerData } = require('node:worker_threads'); setInterval(() => process.ppid !== workerData && process.kill(process.pid, 'SIGKILL'), 100);", { eval: true, workerData: process.ppid }).unref();
  // What keeps it from ever taking a run is said to the server, once, not as a stack every time it is tried.
  try {
    const { DatabaseSync } = await import('node:sqlite');
    const appDb = path.join(ROOT, 'data', 'app.db'), contentDb = path.join(ROOT, 'data', 'collections.db');
    db = new DatabaseSync(fs.existsSync(appDb) ? appDb : ':memory:');
    db.exec('PRAGMA busy_timeout = 5000');
    if (fs.existsSync(contentDb)) db.exec(`ATTACH DATABASE '${contentDb.replaceAll("'", "''")}' AS content`);
    else C = 'main';
  } catch (e) {
    return process.send({ broken: String(e?.message ?? e) }, () => process.exit(1));
  }
  const internal = (name) => { try { return createRequire(import.meta.url)(`internal/deps/acorn/${name}`); } catch { return null; } };
  const acorn = internal('acorn/dist/acorn'), walk = internal('acorn-walk/dist/walk');
  parser = acorn && walk && { acorn, walk };
  // `gc` for this process alone: a context made once the flag is off again has none.
  v8.setFlagsFromString('--expose-gc');
  const gc = vm.runInNewContext('gc');
  v8.setFlagsFromString('--no-expose-gc');
  const held = () => v8.getHeapStatistics().used_heap_size > KEEP_MB * 1048576;
  process.on('unhandledRejection', (e) => console.error('一个没有人等的 Promise 失败了：', worded(e)));
  // The next run's context, made while nothing runs.
  const fresh = () => {
    const run = { timers: new Set(), timed: 0, bytes: null, ctx: vm.createContext(vm.constants.DONT_CONTEXTIFY) };
    run.api = PRELUDE.runInContext(run.ctx)(hostFor(run), () => run.bytes, () => performance.now(), performance.timeOrigin);
    return run;
  };
  let next = fresh(), busy = false;
  // After a run's answer: a run stopped at its time may still be going (a promise waiting), and a process holding
  // too much has no room to give the next run. Either ends this process; else the next run.
  const after = (late) => {
    if (!late && held()) gc();
    if (late || held()) return process.send('bye', () => process.exit(0));
    next = fresh();
    busy = false;
    take();
  };
  const runOne = async ({ id, file, req, bytes, timeMs }) => {
    const run = next;
    const end = performance.now() + timeMs;
    run.bytes = bytes;
    current = run;
    let began = false;
    // The run's answer, whatever the database says at its end: a commit or a rollback that fails is a run that
    // failed, never a process left without an answer to give.
    const finish = (answer) => {
      if (current !== run) return;
      current = null;
      clearTimeout(stop);
      for (const t of run.timers) clearTimeout(t);
      const late = performance.now() > end;
      let sent = late || run.ended ? null : answer;
      if (run.ended && !late) console.error(`${path.relative(ROOT, file)}：${run.ended}`);
      try {
        if (began && !run.ended) db.exec(sent && sent.status < 400 ? 'COMMIT' : 'ROLLBACK');
      } catch (e) {
        console.error(`${path.relative(ROOT, file)}：${e.message}`);
        sent = null;
        try { db.exec('ROLLBACK'); } catch {}
      }
      process.send({ id, out: sent });
      setImmediate(() => after(late));
    };
    const stop = setTimeout(() => {
      console.error(`${path.relative(ROOT, file)}：运行超过了 ${timeMs} 毫秒，停下了。`);
      finish(null);
    }, timeMs);
    try {
      db.exec('BEGIN IMMEDIATE');
      began = true;
      readDefs();
      const handler = (await load(run, file)).default;
      if (typeof handler !== 'function') throw new Error(`${path.relative(ROOT, file)} 没有 export default 一个函数。`);
      run.api.go(handler, req, (text, data, why) => {
        if (why !== undefined) {
          if (current === run) console.error(why);
          return finish(null);
        }
        try {
          if (tooDeep(text)) throw new Error(`${path.relative(ROOT, file)}：返回的内容读不出来（嵌套太深？最多 128 层）`);
          finish(answerOf(JSON.parse(text), data));
        } catch (e) {
          console.error(e);
          finish(null);
        }
      });
    } catch (e) {
      if (current === run) console.error(worded(e));
      finish(null);
    }
  };
  // 'start' is on its way to the server before the run begins: a run it never heard begin was never begun.
  take = () => {
    if (busy || !queue.length) return;
    busy = true;
    const job = queue.shift();
    process.send({ start: job.id }, () => runOne(job));
  };
  process.send({ ready: parser ? 'parser' : vm.SourceTextModule ? 'modules' : 'none' });
  take();
}

// A function file as a script a context can run again and again (`vm.Script`, compiled once): its imports and
// exports turned into calls on `__hc` (the prelude's `evaluate`), found by Node's own parser (acorn, reached with
// `--expose-internals`). Kept by the file and its text, so an edited file is made again (and an error names its own
// file, when two have one text).
// ponytail: every text kept until 500 are, then all let go.
const SCRIPTS = new Map();
// The names a pattern binds (`a`, `{ a, b: [c] }`, `...d`).
const names = (p) => (p.type === 'Identifier' ? [p.name] : p.type === 'ObjectPattern' ? p.properties.flatMap((q) => names(q.type === 'RestElement' ? q.argument : q.value))
  : p.type === 'ArrayPattern' ? p.elements.filter(Boolean).flatMap(names) : p.type === 'RestElement' ? names(p.argument) : p.type === 'AssignmentPattern' ? names(p.left) : []);
function scriptOf(acorn, walk, file, text) {
  const kept = SCRIPTS.get(`${file}\0${text}`);
  if (kept) return kept;
  let ast;
  try {
    ast = acorn.parse(text, { ecmaVersion: 'latest', sourceType: 'module', allowHashBang: true });
  } catch (e) {
    throw new SyntaxError(`${path.relative(ROOT, file)}：${e.message}`);
  }
  const specs = [], edits = [], top = [], own = [], stars = [], imports = new Map();
  const dep = (source) => (specs.includes(source.value) ? specs.indexOf(source.value) : specs.push(source.value) - 1);
  const key = (n) => JSON.stringify(n.type === 'Literal' ? n.value : n.name);
  const get = (i, name) => `__hc.get(${i}, ${name})`;
  // A statement taken out, its lines kept: a line number in an error is the file's own.
  const blank = (n) => edits.push([n.start, n.end, text.slice(n.start, n.end).replace(/[^\n]/g, '')]);
  // A `#!` line, which only the first line of a file may be: the wrapper comes before it.
  if (text.startsWith('#!')) edits.push([0, text.search(/[\n\r\u2028\u2029]|$/), '']);
  for (const n of ast.body) {
    if (n.type === 'ImportDeclaration') {
      const i = dep(n.source);
      for (const s of n.specifiers) {
        const from = s.type === 'ImportNamespaceSpecifier' ? `__hc.ns(${i})` : get(i, s.type === 'ImportDefaultSpecifier' ? '"default"' : key(s.imported));
        top.push(`const ${s.local.name} = ${from};`);
        if (s.type !== 'ImportNamespaceSpecifier') imports.set(s.local.name, from);
      }
      blank(n);
    } else if (n.type === 'ExportAllDeclaration') {
      const i = dep(n.source);
      if (n.exported) own.push(`get [${key(n.exported)}]() { return __hc.ns(${i}); }`);
      else stars.push(i);
      blank(n);
    } else if (n.type === 'ExportNamedDeclaration' && n.declaration) {
      const d = n.declaration;
      for (const name of d.type === 'VariableDeclaration' ? d.declarations.flatMap((x) => names(x.id)) : [d.id.name]) own.push(`get ${JSON.stringify(name)}() { return ${name}; }`);
      edits.push([n.start, d.start, '']);
    } else if (n.type === 'ExportNamedDeclaration') {
      const i = n.source ? dep(n.source) : -1;
      for (const s of n.specifiers) {
        if (i >= 0) top.push(`${get(i, key(s.local))};`);
        own.push(`get [${key(s.exported)}]() { return ${i >= 0 ? get(i, key(s.local)) : imports.get(s.local.name) ?? s.local.name}; }`);
      }
      blank(n);
    } else if (n.type === 'ExportDefaultDeclaration') {
      const d = n.declaration;
      if (d.id && (d.type === 'FunctionDeclaration' || d.type === 'ClassDeclaration')) {
        own.push(`get default() { return ${d.id.name}; }`);
        edits.push([n.start, d.start, '']);
      } else {
        own.push('get default() { return __hc_default; }');
        // As a property `default`, so that a function or class without a name of its own is named `default`. From
        // the word `default` to the statement's end, so that brackets around it (`export default (x);`) stay whole.
        const word = text.indexOf('default', n.start) + 'default'.length, end = text[n.end - 1] === ';' ? n.end - 1 : n.end;
        edits.push([n.start, word, 'const __hc_default = ({ default: ('], [end, end, `) }).default${end === n.end ? ';' : ''}`]);
      }
    }
  }
  if (text.includes('import.meta')) {
    walk.simple(ast, { MetaProperty: (m) => m.meta.name === 'import' && edits.push([m.start, m.end, '__hc_meta']) });
    top.push('const __hc_meta = Object.create(null);');
  }
  // Refused as the harness refuses the file when it is written: an import while it runs never finds its file there.
  if (text.includes('import')) walk.simple(ast, { ImportExpression: () => { throw new SyntaxError(lateImport(file)); } });
  // An imported name follows the binding of the file it comes from, as a module's does: each reading of it, where
  // the name is not one the function declares itself, asks that file's exports again. (Its `const` stays, so that
  // writing to it fails as writing to an import does.)
  if (imports.size) {
    walk.ancestor(ast, {
      Identifier(id, _, up) {
        const from = imports.get(id.name), parent = up[up.length - 2];
        if (!from || parent.type === 'UpdateExpression' || up.some((scope) => declares(walk, scope).has(id.name))) return;
        // In brackets only after `new` (`new X()`, `new X.Y()`): `new __hc.get(…)()` would make `get` the constructor.
        // Not everywhere: a line that began with one would be read as a call on the line before.
        let k = up.length - 1;
        while (up[k - 1].type === 'MemberExpression' && up[k - 1].object === up[k]) k--;
        const called = up[k - 1].type === 'NewExpression' && up[k - 1].callee === up[k];
        edits.push([id.start, id.end, parent.type === 'Property' && parent.shorthand ? `${id.name}: ${from}` : called ? `(${from})` : from]);
      },
    });
  }
  let body = text;
  for (const [a, b, s] of edits.sort((x, y) => y[0] - x[0] || y[1] - x[1])) body = body.slice(0, a) + s + body.slice(b);
  const source = `(async function (__hc) {'use strict';${top.join('')}${body}\n;return __hc.done({ ${own.join(', ')} }, [${stars}]);\n})`;
  if (SCRIPTS.size >= 500) SCRIPTS.clear();
  const made = { specs, script: new vm.Script(source, { filename: file }) };
  SCRIPTS.set(`${file}\0${text}`, made);
  return made;
}

// The names a part of a script declares for itself, for `scriptOf`: a function's parameters, its `var`s and its own
// name; a block's `let`, `const`, classes and functions; a loop's head; a `catch`'s parameter; a class's name.
const SCOPES = new WeakMap();
function declares(walk, n) {
  if (SCOPES.has(n)) return SCOPES.get(n);
  const declared = (d) => d.declarations.flatMap((x) => names(x.id));
  const lexical = (list) => list.flatMap((s) => (s.type === 'VariableDeclaration' && s.kind !== 'var' ? declared(s) : (s.type === 'FunctionDeclaration' || s.type === 'ClassDeclaration') && s.id ? [s.id.name] : []));
  const vars = (body) => {
    const out = [];
    walk.recursive(body, null, { Function() {}, StaticBlock() {}, VariableDeclaration(d, st, c) {
      if (d.kind === 'var') out.push(...declared(d));
      for (const x of d.declarations) if (x.init) c(x.init, st, 'Expression');
    } });
    return out;
  };
  const head = (d) => (d?.type === 'VariableDeclaration' ? declared(d) : []);
  const found = new Set(
    n.type === 'FunctionDeclaration' || n.type === 'FunctionExpression' || n.type === 'ArrowFunctionExpression'
      ? [...n.params.flatMap(names), ...(n.type === 'FunctionExpression' && n.id ? [n.id.name] : []), ...(n.type === 'ArrowFunctionExpression' ? [] : ['arguments']), ...vars(n.body)]
      : n.type === 'StaticBlock' ? [...lexical(n.body), ...n.body.flatMap(vars)]
      : n.type === 'BlockStatement' ? lexical(n.body)
      : n.type === 'SwitchStatement' ? lexical(n.cases.flatMap((c) => c.consequent))
      : n.type === 'ForStatement' ? head(n.init)
      : n.type === 'ForInStatement' || n.type === 'ForOfStatement' ? head(n.left)
      : n.type === 'CatchClause' ? (n.param ? names(n.param) : [])
      : (n.type === 'ClassDeclaration' || n.type === 'ClassExpression') && n.id ? [n.id.name]
      : [],
  );
  SCOPES.set(n, found);
  return found;
}

// A file's text, as the engine takes it: TypeScript with its types taken out. Read again once the file changed (its
// times or its size), else kept: a look at the file costs a tenth of reading it. Its change time too, which a tool
// that sets every file's time to one value does not set.
const SOURCES = new Map();
function source(file) {
  const { mtimeMs, ctimeMs, size } = fs.statSync(file);
  const kept = SOURCES.get(file);
  if (kept?.mtimeMs === mtimeMs && kept.ctimeMs === ctimeMs && kept.size === size) return kept.text;
  const text = fs.readFileSync(file, 'utf8');
  SOURCES.set(file, { mtimeMs, ctimeMs, size, text: file.endsWith('.ts') ? typesOut(text) : text });
  return SOURCES.get(file).text;
}
// TypeScript's types taken out where they are, so that a line in an error is the file's own; what is more than types
// (`constructor(public x: number)`) written out as JavaScript, its lines then moved, in a Node that still can (22 to
// 25; Node 26 no longer writes it out, and the file fails as stripping it failed).
function typesOut(text) {
  try {
    return stripTypeScriptTypes(text);
  } catch (e) {
    try { return stripTypeScriptTypes(text, { mode: 'transform' }); } catch { throw e; }
  }
}
// What a run threw, or left failing, as words. Never handed to `console` as it is: `util.inspect` would call the
// run's own functions on it (`Symbol.for('nodejs.util.inspect.custom')`) with objects of this process.
const worded = (e) => { try { return String(e?.stack ?? e); } catch { return '（说不出来的错误）'; } };
// Node's own parser, for `scriptOf`; null in a Node that no longer has it where this looks.
let parser = null;

// The function file and what it imports, each read as it is now and run afresh in the run's context: their exports.
async function load(run, file, made = new Map(), trail = []) {
  if (!parser) return loadModules(run.ctx, file);
  if (trail.includes(file)) throw new Error(`函数文件的引入绕成了一圈（${[...trail, file].map((f) => path.relative(BACK, f)).join(' → ')}）：把两边都要用的部分放到另一个文件里。`);
  if (!made.has(file)) {
    const { specs, script } = scriptOf(parser.acorn, parser.walk, file, source(file));
    const deps = [];
    for (const spec of specs) deps.push(await load(run, imported(file, spec), made, [...trail, file]));
    made.set(file, await run.api.evaluate(script.runInContext(run.ctx), deps, specs));
  }
  return made.get(file);
}
// Without the parser: each file a module of its own (`vm`'s SourceTextModule). The same, but Node never lets go of
// one, so a process is ended sooner (`KEEP_MB`).
async function loadModules(ctx, file) {
  const made = new Map();
  const module = (f) => {
    // Without a parser to refuse it early, `import(…)` fails as it runs, with an error of the run's own.
    const late = () => { throw vm.runInContext(`new SyntaxError(${JSON.stringify(lateImport(f))})`, ctx); };
    if (!made.has(f)) made.set(f, new vm.SourceTextModule(source(f), { context: ctx, identifier: pathToFileURL(f).href, importModuleDynamically: late }));
    return made.get(f);
  };
  const main = module(file);
  await main.link((spec, from) => module(imported(fileURLToPath(from.identifier), spec)));
  await main.evaluate();
  return main.namespace;
}
const lateImport = (file) => `函数文件“${path.relative(BACK, file)}”里用了 import(…)：函数只支持写在文件开头的 import … from "./_lib.js"（引入 _fn 文件夹里的函数文件），运行时再 import(…) 是找不到文件的。`;
// The file an import names, read against the file that imports it, as the harness reads it (`func::resolve`).
function imported(from, spec) {
  const to = path.resolve(path.dirname(from), spec);
  if (/^\.\.?\//.test(spec) && EXTS.includes(path.extname(to)) && to.startsWith(BACK + path.sep) && isFile(to)) return to;
  throw new Error(`函数文件“${path.relative(BACK, from)}”不能引入“${spec}”：只能引入 _fn 文件夹里的函数文件（.js、.mjs、.ts），用相对路径并写出扩展名，比如 "./_lib.js" 或 "../_shared/money.js"。`);
}

function send(res, status, body, headers = {}) {
  const text = typeof body === 'string' || body instanceof Uint8Array;
  res.writeHead(status, { 'content-type': text ? 'text/plain; charset=utf-8' : JSON_TYPE, 'cache-control': 'no-store', ...headers });
  res.end(text ? body : JSON.stringify(body));
}

// As the harness types a site file (`site::content_type`); a test holds the two together.
const TYPES = { html: 'text/html; charset=utf-8', css: 'text/css; charset=utf-8', js: 'text/javascript; charset=utf-8', mjs: 'text/javascript; charset=utf-8',
  jsx: 'text/javascript; charset=utf-8', ts: 'text/javascript; charset=utf-8', tsx: 'text/javascript; charset=utf-8', json: 'application/json; charset=utf-8',
  map: 'application/json; charset=utf-8', webmanifest: 'application/manifest+json; charset=utf-8', svg: 'image/svg+xml; charset=utf-8', txt: 'text/plain; charset=utf-8',
  md: 'text/markdown; charset=utf-8', xml: 'application/xml; charset=utf-8', png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp',
  avif: 'image/avif', ico: 'image/x-icon', woff: 'font/woff', woff2: 'font/woff2', ttf: 'font/ttf', otf: 'font/otf', mp4: 'video/mp4', webm: 'video/webm',
  mov: 'video/quicktime', pdf: 'application/pdf', mp3: 'audio/mpeg', wav: 'audio/wav', ogg: 'audio/ogg', m4a: 'audio/mp4', eot: 'application/vnd.ms-fontobject',
  wasm: 'application/wasm', csv: 'text/csv; charset=utf-8', zip: 'application/zip', bmp: 'image/bmp', tif: 'image/tiff', tiff: 'image/tiff' };
// `file` sent as it is read, a piece at a time, with its length: never whole in memory, whatever its size. A read
// that fails half-way ends the connection, so the answer is not taken for the whole file.
function sendFile(res, file, status, headers) {
  res.writeHead(status, { ...headers, 'content-length': fs.statSync(file).size });
  fs.createReadStream(file).on('error', () => res.destroy()).pipe(res);
}
// A file of the site as the harness sends one: to be checked again before it is used (`no-cache`).
function serveFile(res, file, status = 200) {
  sendFile(res, file, status, { 'content-type': TYPES[path.extname(file).slice(1).toLowerCase()] || 'application/octet-stream', 'cache-control': 'no-cache' });
}
// `site/` (or a wrapped 端's folder, at the root of its own port) as the harness serves the site (`pages::candidates`),
// by the address as it came, not decoded (no file of a site has a `%` in its name): `/` and `/a/` are `index.html`
// and `a/index.html`, `/a.css` is that file, `/a` is `a.html` or `a/index.html`.
// The uploads are answered by `upload` alone: reached any other way (another case or `ſ` for `s` on a disk that
// ignores them), they are not files of the site. The disk says where a name lands.
const real = (p) => { try { return fs.realpathSync.native(p); } catch { return p; } };
const UPLOADED = path.join(real(SITE), 'uploads').toLowerCase() + path.sep;
function staticFile(res, address, end) {
  const root = path.join(SITE, end);
  const inside = (p) => (p.startsWith(root + path.sep) || p === root) && !real(p).toLowerCase().startsWith(UPLOADED);
  const rel = address.replace(/^\/+/, '');
  const tries = rel.includes('%') ? [] : rel === '' || rel.endsWith('/') ? [rel + 'index.html'] : rel.split('/').pop().includes('.') ? [rel] : [rel + '.html', rel + '/index.html'];
  for (const t of tries) {
    const p = path.join(root, t);
    if (inside(p) && isFile(p)) return serveFile(res, p);
  }
  // No file there. An address that names none is the 200.html's of the 端 it is in, or the site's.
  const named = rel.replace(/\/+$/, '').split('/').pop().includes('.');
  const first = rel.split('/')[0];
  const fallback = path.join(root, !end && rel.includes('/') && isDir(path.join(root, first)) ? first : '', '200.html');
  if (!named && inside(fallback) && isFile(fallback)) return serveFile(res, fallback);
  // A file that is not there (a picture a page still names) gets a few bytes; anything else the not-found page.
  if (named && !/\.html?$/.test(rel)) return words(res, 404, '没有这个文件。', 'no-cache');
  const missing = [path.join(root, '404.html'), path.join(SITE, '404.html')].find(isFile);
  if (missing) return serveFile(res, missing, 404);
  words(res, 404, 'Not found', 'no-cache');
}
// Plain text as the harness sends it, kept as it says (`no-cache`), or as the browser likes.
function words(res, status, said, cache) {
  res.writeHead(status, { 'content-type': 'text/plain; charset=utf-8', ...(cache && { 'cache-control': cache }) });
  res.end(said);
}
// An upload as the harness sent it: only a name it gave (`<32 hex>.<extension>`), and never as a page.
function upload(res, name) {
  const m = /^[0-9a-f]{32}\.([a-z0-9]+)$/.exec(name);
  const kind = m && Object.hasOwn(UPLOADS, m[1]) && UPLOADS[m[1]];
  const file = path.join(SITE, ...UPLOAD_URL.split('/').filter(Boolean), name);
  if (!kind || !isFile(file)) return send(res, 404, { error: '文件不存在：请检查 /uploads/ 后面的文件名。' });
  const headers = { 'content-type': kind, 'cache-control': 'public, max-age=31536000, immutable', 'x-content-type-options': 'nosniff' };
  if (kind === 'application/pdf' || kind === 'application/octet-stream') headers['content-disposition'] = 'attachment';
  sendFile(res, file, 200, headers);
}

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

// What a Next.js page asks its server's image optimizer for (`/_next/image?url=%2Fhero.jpg&w=640&q=75`): the picture
// of the site it names, sent as it is, as the harness sends it. Only a path of this site, never another host.
function nextImage(url) {
  if (!url.pathname.endsWith('/_next/image')) return null;
  const picture = url.searchParams.get('url') ?? '';
  if (!picture.startsWith('/') || picture.startsWith('//') || /[\\?#\0-\x1f]/.test(picture)) return null;
  return url.pathname.slice(0, -'/_next/image'.length) + picture;
}

// `%xx` decoded where it is one, as the harness's shield decodes an address (anything else kept as it is).
const loose = (s) => s.replace(/%([0-9a-fA-F]{2})/g, (_, h) => String.fromCharCode(parseInt(h, 16)));

async function answer(req, res, end) {
  // The harness's shield refuses an address that climbs out of its folder before anything looks at it: a program
  // (an API, a function, a route) reads why as JSON, a page's visitor as words.
  if (/\.\.[/\\]|\0/.test(loose(loose(req.url)))) {
    const asked = req.url.split('?')[0];
    if (!(asked.startsWith('/api/') || asked === '/mcp' || asked.split('/').includes('_fn') || route(req.method, asked))) return words(res, 403, '已拒绝访问。\nAccess refused.');
    res.writeHead(403, { 'content-type': 'application/json' });
    return res.end(JSON.stringify({ ok: false, error: '已拒绝访问。\nAccess refused.' }));
  }
  const url = new URL(req.url, 'http://localhost');
  const segs = url.pathname.split('/').filter(Boolean);
  // A route takes the parts of its address as data, decoded, as the harness does (`/api/x/a%2Fb` gives `a/b`).
  if (socketio(url.pathname, url.searchParams)) return send(res, 501, { error: 'standalone/server.mjs 不提供 Socket.IO：见这个文件的开头和 HOST-API.md 第 4.4 节。' });
  const routed = route(req.method, url.pathname);
  // Elsewhere each part is what the function lookup sees. One that does not decode, holds a slash, a backslash or a
  // NUL, or is `.` or `..`, would step out of its rules: never looked up (the files go by the address as it came).
  const parts = segs.map((s) => { try { return decodeURIComponent(s); } catch { return null; } });
  const strange = !routed && parts.some((d) => d === null || /[/\\\0]/.test(d) || d === '.' || d === '..');
  // The back end's folder is reached through its routes only.
  const hidden = parts[0]?.toLowerCase() === '_server';
  const own = end ? [end, ...parts] : parts;
  const file = routed || strange || hidden ? null : fnFile(own);
  const found = hidden ? null : routed ?? (file ? { file, params: {} } : null);
  // Only a function's address takes the body, as in the harness: anywhere else it is read to its end and dropped.
  const bytes = await body(req, found ? MAX_BODY : 0);
  // The harness answers its back end's folder so; another way to it is an address with no file.
  if (segs[0] === '_server') return words(res, 404, '没有这个页面。');
  const reading = req.method === 'GET' || req.method === 'HEAD';
  if (!end && reading && WRAPPED.includes(segs[0]) && segs[1] !== '_fn') {
    const host = String(req.headers.host || 'localhost').replace(/:\d+$/, '');
    res.writeHead(302, { location: `http://${host}:${PORTS.get(segs[0])}/${segs.slice(1).join('/')}${url.search}` });
    return res.end();
  }
  if (reading && url.pathname.startsWith(UPLOAD_URL)) return upload(res, url.pathname.slice(UPLOAD_URL.length));
  if (!found) {
    if (own.includes('_fn')) return send(res, 404, { error: '没有这个功能。' });
    if (reading) return staticFile(res, nextImage(url) ?? url.pathname, end);
    return words(res, 405, '网站页面只接受 GET 请求。');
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
    else if (type.includes('json') || !type) { try { parsed = tooDeep(text) ? null : JSON.parse(text); } catch { parsed = null; } }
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
  const out = await call(target, ordered(run), bytes, Number(found.route?.time_ms) > 0 ? Number(found.route.time_ms) : TIME_MS);
  if (out === DOWN) return send(res, 503, { error: '这个功能现在跑不了，请稍后再试。' });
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
  options = takes(WANTED) ? WANTED : WANTED.filter((o) => takes([o]));
  fill();
  for (const end of WRAPPED) console.log(`${end}: http://localhost:${PORTS.get(end)}`);
  console.log(`http://localhost:${PORTS.get('')}`);
} else {
  await serve();
}
