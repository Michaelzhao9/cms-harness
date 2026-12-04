// Kelpwick Notes — the boatyard crew handbook's API, plus the static site in front of it.
//
// In production nginx served front/ (with try_files, a rewrite for /notes/<slug>, a redirect map for the old
// blog and wiki addresses, and error_page 404) and proxied /api/ and /internal/ to a small API process. This
// one Node 22 process plays both parts so the whole site runs from one command; the nginx behaviour it
// reproduces is described in README.md.
//
// Run: node back/server.mjs   (env: see README.md)

import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const env = process.env;
const PORT = Number(env.PORT || 8080);
const ROOT = path.resolve(env.STATIC_ROOT || path.join(here, '..', 'front'));
const PUBLIC_DIR = path.resolve(env.GENERATED_DIR || path.join(here, '..', 'var', 'public'));   // sitemap.xml, feed.xml
const SITE_URL = (env.SITE_URL || 'https://notes.kelpwick.example').replace(/\/$/, '');
const CORS_ORIGINS = (env.CORS_ORIGINS || '').split(',').map((s) => s.trim()).filter(Boolean);
const CRON_TOKEN = env.CRON_TOKEN;
const KEEP_REVISIONS = 10;
const PURGE_AFTER_DAYS = 30;

const db = new DatabaseSync(env.NOTES_DB || path.join(here, '..', 'var', 'notes.db'));
db.exec('PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;');
const one = (sql, ...a) => db.prepare(sql).get(...a);
const all = (sql, ...a) => db.prepare(sql).all(...a);
const run = (sql, ...a) => db.prepare(sql).run(...a);
const now = () => new Date().toISOString().replace(/\.\d{3}Z$/, 'Z');

// ---------------------------------------------------------------- nginx: redirect map for old addresses
// Same file nginx loaded with `map $uri $new_uri { include redirects.map; }`: exact keys first, then
// regular expressions (~ case-sensitive, ~* not) in file order; $name in the value is a named capture.
const redirects = { exact: new Map(), regex: [] };
for (const raw of fs.readFileSync(path.join(here, 'redirects.map'), 'utf8').split('\n')) {
  const line = raw.replace(/#.*$/, '').trim();
  if (!line) continue;
  const [, quoted, bare, value] = /^(?:"([^"]+)"|(\S+))\s+(\S+);$/.exec(line);
  const key = quoted ?? bare;
  if (key.startsWith('~')) redirects.regex.push([new RegExp(key.replace(/^~\*?/, '').replace(/\(\?P</g, '(?<'), key.startsWith('~*') ? 'i' : ''), value]);
  else redirects.exact.set(key, value);
}
function redirectFor(p) {
  if (redirects.exact.has(p)) return redirects.exact.get(p);
  for (const [re, value] of redirects.regex) {
    const m = re.exec(p);
    if (m) return value.replace(/\$(\w+)/g, (_, k) => m.groups?.[k] ?? '');
  }
  return null;
}

// ---------------------------------------------------------------- helpers
class ApiError extends Error { constructor(status, code, message, headers = {}) { super(message); Object.assign(this, { status, code, headers }); } }
// Strong validator for one revision of a note: changes whenever the note is saved.
const etagOf = (n) => `"${crypto.createHash('sha256').update(`${n.id}:${n.rev}:${n.updated_at}`).digest('hex').slice(0, 16)}"`;
const tagsOf = (id) => all('SELECT t.name FROM note_tags nt JOIN tags t ON t.id = nt.tag_id WHERE nt.note_id = ? ORDER BY t.name', id).map((r) => r.name);
const noteJson = (n) => ({ slug: n.slug, title: n.title, body: n.body, tags: tagsOf(n.id), author: n.author, rev: n.rev, created_at: n.created_at, updated_at: n.updated_at });
const plain = (body) => body.replace(/^\s*(#+|>|-|\d+\.)\s+/gm, '').replace(/\[([^\]]*)\]\([^)]*\)/g, '$1').replace(/[*_`]/g, '').replace(/\s+/g, ' ').trim();
const excerpt = (body) => { const t = plain(body); return t.length > 140 ? t.slice(0, t.lastIndexOf(' ', 140)) + '…' : t; };
const escapeHtml = (s) => s.replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
// Matches of any term, marked, in the sentence around the first match (search results show this).
function snippet(text, terms) {
  const flat = plain(text);
  const re = new RegExp(terms.map((t) => t.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|'), 'i');
  const at = flat.search(re);
  if (at < 0) return escapeHtml(flat.slice(0, 120));
  let start = Math.max(0, flat.lastIndexOf(' ', Math.max(0, at - 50)) + 1), end = flat.indexOf(' ', at + 70);
  if (at - start > 60) start = at;
  end = end < 0 ? flat.length : end;
  const marked = escapeHtml(flat.slice(start, end)).replace(new RegExp(re.source, 'gi'), (m) => `<mark>${m}</mark>`);
  return `${start > 0 ? '…' : ''}${marked}${end < flat.length ? '…' : ''}`;
}
function apiKey(req, scope) {
  const key = req.headers['x-api-key'];
  if (!key) throw new ApiError(401, 'unauthorized', 'Send an API key in the X-Api-Key header');
  const row = one('SELECT * FROM api_keys WHERE key_hash = ? AND revoked_at IS NULL', crypto.createHash('sha256').update(key).digest('hex'));
  if (!row) throw new ApiError(401, 'unauthorized', 'Unknown or revoked API key');
  if (scope === 'write' && row.scope !== 'write') throw new ApiError(403, 'forbidden', 'This API key can only read');
  run('UPDATE api_keys SET last_used_at = ? WHERE id = ?', now(), row.id);
  return row;
}
const etagList = (h) => (h || '').split(',').map((s) => s.trim().replace(/^W\//, '')).filter(Boolean);
function findNote(slug) {
  const n = one('SELECT * FROM notes WHERE slug = ?', slug);
  if (!n) throw new ApiError(404, 'not_found', `No note with slug "${slug}"`);
  if (n.deleted_at) throw new ApiError(410, 'gone', `The note "${slug}" was deleted`);
  return n;
}
function setTags(noteId, tags) {
  run('DELETE FROM note_tags WHERE note_id = ?', noteId);
  for (const name of [...new Set(tags.map((t) => String(t).trim().toLowerCase()).filter(Boolean))]) {
    run('INSERT INTO tags (name) VALUES (?) ON CONFLICT (name) DO NOTHING', name);
    run('INSERT INTO note_tags (note_id, tag_id) SELECT ?, id FROM tags WHERE name = ?', noteId, name);
  }
}
function validateNote(b, creating) {
  if (typeof b.title !== 'string' || !b.title.trim()) throw new ApiError(422, 'invalid', 'title is required');
  if (b.title.length > 200) throw new ApiError(422, 'invalid', 'title is longer than 200 characters');
  if (typeof b.body !== 'string') throw new ApiError(422, 'invalid', 'body must be a string');
  if (b.tags !== undefined && !Array.isArray(b.tags)) throw new ApiError(422, 'invalid', 'tags must be a list');
  if (creating && b.slug !== undefined && !/^[a-z0-9]+(-[a-z0-9]+)*$/.test(b.slug)) throw new ApiError(422, 'invalid', 'slug may only hold a-z, 0-9 and single dashes');
}

// ---------------------------------------------------------------- server-sent events
const streams = new Set();
const recent = [];               // the last 100 events, replayed to a client that reconnects with Last-Event-ID
let eventSeq = Date.now();      // ids keep growing across restarts, so an old Last-Event-ID never skips new events
function publish(event, data) {
  const ev = { id: ++eventSeq, event, data: JSON.stringify(data) };
  recent.push(ev); if (recent.length > 100) recent.shift();
  for (const res of streams) res.write(`id: ${ev.id}\nevent: ${ev.event}\ndata: ${ev.data}\n\n`);
}
const changed = (n) => ({ slug: n.slug, title: n.title, rev: n.rev, etag: etagOf(n), updated_at: n.updated_at });

// ---------------------------------------------------------------- API routes
const routes = [];
const route = (method, pattern, fn) => routes.push({ method, re: new RegExp('^' + pattern.replace(/:(\w+)/g, '(?<$1>[^/]+)') + '$'), fn });

route('GET', '/api/notes', (req) => {
  const limit = req.query.has('limit') ? Number(req.query.get('limit')) : 10;
  if (!Number.isInteger(limit) || limit < 1 || limit > 50) throw new ApiError(400, 'invalid', 'limit must be between 1 and 50');
  const where = ['n.deleted_at IS NULL']; const args = [];
  if (req.query.get('tag')) { where.push('EXISTS (SELECT 1 FROM note_tags nt JOIN tags t ON t.id = nt.tag_id WHERE nt.note_id = n.id AND t.name = ?)'); args.push(req.query.get('tag')); }
  if (req.query.get('after')) {
    const [at, id] = Buffer.from(req.query.get('after'), 'base64url').toString().split('|');
    if (!at || !Number(id)) throw new ApiError(400, 'invalid', 'after is not a cursor from this API');
    where.push('(n.updated_at < ? OR (n.updated_at = ? AND n.id < ?))'); args.push(at, at, Number(id));
  }
  const rows = all(`SELECT n.* FROM notes n WHERE ${where.join(' AND ')} ORDER BY n.updated_at DESC, n.id DESC LIMIT ?`, ...args, limit + 1);
  const page = rows.slice(0, limit);
  const last = page[page.length - 1];
  return { body: {
    notes: page.map((n) => ({ slug: n.slug, title: n.title, tags: tagsOf(n.id), rev: n.rev, updated_at: n.updated_at, excerpt: excerpt(n.body) })),
    next: rows.length > limit ? Buffer.from(`${last.updated_at}|${last.id}`).toString('base64url') : null,
  } };
});

route('GET', '/api/notes/:slug', (req, { slug }) => {
  const n = findNote(slug);
  const etag = etagOf(n);
  const headers = { ETag: etag, 'Cache-Control': 'no-cache' };
  const inm = etagList(req.headers['if-none-match']);
  if (inm.includes(etag) || inm.includes('*')) return { status: 304, headers };
  return { headers, body: noteJson(n) };
});

route('GET', '/api/notes/:slug/revisions', (req, { slug }) => {
  const n = findNote(slug);
  const rows = all('SELECT rev, title, author, created_at FROM revisions WHERE note_id = ? ORDER BY rev DESC', n.id);
  return { body: { slug, current: n.rev, revisions: rows.map((r) => ({ ...r })) } };
});

route('POST', '/api/notes', (req) => {
  const key = apiKey(req, 'write');
  const b = req.json();
  validateNote(b, true);
  const slug = b.slug || b.title.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '');
  if (!slug) throw new ApiError(422, 'invalid', 'title needs at least one letter or digit to make a slug');
  if (one('SELECT 1 FROM notes WHERE slug = ?', slug)) throw new ApiError(409, 'conflict', `A note with slug "${slug}" already exists`);
  const t = now();
  const { lastInsertRowid } = run('INSERT INTO notes (slug, title, body, author, rev, created_at, updated_at) VALUES (?, ?, ?, ?, 1, ?, ?)', slug, b.title.trim(), b.body, key.owner, t, t);
  setTags(lastInsertRowid, b.tags || []);
  const n = one('SELECT * FROM notes WHERE id = ?', lastInsertRowid);
  publish('note.created', changed(n));
  return { status: 201, headers: { Location: `/api/notes/${slug}`, ETag: etagOf(n) }, body: noteJson(n) };
});

route('PUT', '/api/notes/:slug', (req, { slug }) => {
  const key = apiKey(req, 'write');
  const n = findNote(slug);
  const ifMatch = req.headers['if-match'];
  if (!ifMatch) throw new ApiError(428, 'precondition_required', 'Send If-Match with the ETag of the version you edited');
  if (!etagList(ifMatch).some((e) => e === '*' || (e === etagOf(n) && !/^W\//.test(ifMatch.trim())))) {
    throw new ApiError(412, 'precondition_failed', `The note changed since you loaded it (it is now revision ${n.rev})`, { ETag: etagOf(n) });
  }
  const b = req.json();
  validateNote(b, false);
  db.exec('BEGIN IMMEDIATE');
  try {
    run('INSERT INTO revisions (note_id, rev, title, body, author, created_at) VALUES (?, ?, ?, ?, ?, ?)', n.id, n.rev, n.title, n.body, n.author, n.updated_at);
    run('UPDATE notes SET title = ?, body = ?, author = ?, rev = rev + 1, updated_at = ? WHERE id = ?', b.title.trim(), b.body, key.owner, now(), n.id);
    if (b.tags) setTags(n.id, b.tags);
    db.exec('COMMIT');
  } catch (e) { db.exec('ROLLBACK'); throw e; }
  const u = one('SELECT * FROM notes WHERE id = ?', n.id);
  publish('note.updated', changed(u));
  return { headers: { ETag: etagOf(u) }, body: noteJson(u) };
});

route('DELETE', '/api/notes/:slug', (req, { slug }) => {
  apiKey(req, 'write');
  const n = findNote(slug);
  if (req.headers['if-match'] && !etagList(req.headers['if-match']).some((e) => e === '*' || e === etagOf(n))) {
    throw new ApiError(412, 'precondition_failed', `The note changed since you loaded it (it is now revision ${n.rev})`, { ETag: etagOf(n) });
  }
  run('UPDATE notes SET deleted_at = ? WHERE id = ?', now(), n.id);
  publish('note.deleted', { slug: n.slug });
  return { status: 204 };
});

route('GET', '/api/tags', () => ({ body: all(`SELECT t.name, COUNT(n.id) AS notes FROM tags t
  JOIN note_tags nt ON nt.tag_id = t.id JOIN notes n ON n.id = nt.note_id AND n.deleted_at IS NULL GROUP BY t.id ORDER BY t.name`).map((r) => ({ ...r })) }));

route('GET', '/api/search', (req) => {
  const q = (req.query.get('q') || '').trim();
  if (!q) throw new ApiError(400, 'invalid', 'q is required');
  const terms = q.split(/\s+/).slice(0, 8);
  // Every term must match; the last one as a prefix, so results appear while typing.
  const match = terms.map((t, i) => `"${t.replace(/"/g, '""')}"${i === terms.length - 1 ? ' *' : ''}`).join(' ');
  const rows = all(`SELECT n.* FROM notes_fts f JOIN notes n ON n.id = f.rowid
    WHERE notes_fts MATCH ? AND n.deleted_at IS NULL ORDER BY n.updated_at DESC, n.id DESC LIMIT 20`, match);
  return { body: { query: q, total: rows.length, results: rows.map((n) => ({ slug: n.slug, title: n.title, snippet: snippet(n.body, terms), updated_at: n.updated_at })) } };
});

route('GET', '/api/events', (req, params, res) => {
  // nginx has `proxy_buffering off; proxy_read_timeout 1h;` for this address.
  res.writeHead(200, { Server: 'nginx', ...req.cors, 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache', Connection: 'keep-alive' });
  res.write('retry: 5000\n: connected\n\n');
  const last = Number(req.headers['last-event-id']);
  if (last) for (const ev of recent.filter((e) => e.id > last)) res.write(`id: ${ev.id}\nevent: ${ev.event}\ndata: ${ev.data}\n\n`);
  streams.add(res);
  const ping = setInterval(() => res.write(': ping\n\n'), 25000);
  res.on('close', () => { clearInterval(ping); streams.delete(res); });
  return { streaming: true };
});

// ---------------------------------------------------------------- the nightly job (called by cron, see README.md)
route('POST', '/internal/cron/nightly', (req) => {
  if (!CRON_TOKEN || req.headers.authorization !== `Bearer ${CRON_TOKEN}`) throw new ApiError(401, 'unauthorized', 'Bad or missing cron token');
  const started = now();
  const pruned = run(`DELETE FROM revisions WHERE id IN (SELECT id FROM (SELECT id, ROW_NUMBER() OVER (PARTITION BY note_id ORDER BY rev DESC) AS k FROM revisions) WHERE k > ?)`, KEEP_REVISIONS).changes;
  const cutoff = new Date(Date.now() - PURGE_AFTER_DAYS * 86400000).toISOString().replace(/\.\d{3}Z$/, 'Z');
  const purged = run('DELETE FROM notes WHERE deleted_at IS NOT NULL AND deleted_at < ?', cutoff).changes;
  run("INSERT INTO notes_fts (notes_fts) VALUES ('optimize')");
  const live = all('SELECT slug, title, body, author, updated_at FROM notes WHERE deleted_at IS NULL ORDER BY updated_at DESC, id DESC');
  fs.mkdirSync(PUBLIC_DIR, { recursive: true });
  const x = (s) => escapeHtml(String(s));
  fs.writeFileSync(path.join(PUBLIC_DIR, 'sitemap.xml'), `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${
    ['/', '/about', '/search'].map((p) => `  <url><loc>${SITE_URL}${p}</loc></url>\n`).join('')}${
    live.map((n) => `  <url><loc>${SITE_URL}/notes/${n.slug}</loc><lastmod>${n.updated_at.slice(0, 10)}</lastmod></url>\n`).join('')}</urlset>\n`);
  const feed = live.slice(0, 20);
  fs.writeFileSync(path.join(PUBLIC_DIR, 'feed.xml'), `<?xml version="1.0" encoding="utf-8"?>\n<feed xmlns="http://www.w3.org/2005/Atom">\n  <title>Kelpwick Notes</title>\n  <link href="${SITE_URL}/"/>\n  <id>${SITE_URL}/</id>\n  <updated>${feed[0]?.updated_at ?? started}</updated>\n${
    feed.map((n) => `  <entry>\n    <title>${x(n.title)}</title>\n    <link href="${SITE_URL}/notes/${n.slug}"/>\n    <id>${SITE_URL}/notes/${n.slug}</id>\n    <updated>${n.updated_at}</updated>\n    <author><name>${x(n.author)}</name></author>\n    <summary>${x(excerpt(n.body))}</summary>\n  </entry>\n`).join('')}</feed>\n`);
  const summary = { revisions_pruned: pruned, notes_purged: purged, sitemap_urls: live.length + 3, feed_entries: feed.length };
  const finished = now();
  run('INSERT INTO job_runs (name, started_at, finished_at, summary) VALUES (?, ?, ?, ?)', 'nightly', started, finished, JSON.stringify(summary));
  return { body: { ok: true, ...summary, started_at: started, finished_at: finished } };
});

// ---------------------------------------------------------------- static site, as nginx served it
const MIME = { '.html': 'text/html', '.css': 'text/css', '.js': 'application/javascript', '.svg': 'image/svg+xml', '.txt': 'text/plain', '.xml': 'text/xml', '.ico': 'image/x-icon' };
function fileIn(root, p) {
  const f = path.resolve(root, '.' + p);
  if (f !== root && !f.startsWith(root + path.sep)) return null;
  try { return fs.statSync(f).isFile() ? f : null; } catch { return null; }
}
function sendFile(res, req, file, status = 200) {
  const data = fs.readFileSync(file), ext = path.extname(file);
  const st = fs.statSync(file);
  res.writeHead(status, { Server: 'nginx', 'Content-Type': MIME[ext] || 'application/octet-stream', 'Content-Length': data.length,
    'Last-Modified': st.mtime.toUTCString(), ETag: `"${Math.floor(st.mtimeMs / 1000).toString(16)}-${st.size.toString(16)}"`,
    ...(/\.(css|js|svg)$/.test(ext) && { 'Cache-Control': 'max-age=604800' }) });
  res.end(req.method === 'HEAD' ? undefined : data);
}
function serveStatic(req, res) {
  const p = decodeURIComponent(req.path);
  const to = redirectFor(p);
  if (to) {
    const page = '<html>\r\n<head><title>301 Moved Permanently</title></head>\r\n<body>\r\n<center><h1>301 Moved Permanently</h1></center>\r\n<hr><center>nginx</center>\r\n</body>\r\n</html>\r\n';
    res.writeHead(301, { Server: 'nginx', Location: to, 'Content-Type': 'text/html', 'Content-Length': page.length });
    return res.end(req.method === 'HEAD' ? undefined : page);
  }
  if (p === '/sitemap.xml' || p === '/feed.xml') {
    const f = fileIn(PUBLIC_DIR, p);
    return f ? sendFile(res, req, f) : sendFile(res, req, path.join(ROOT, '404.html'), 404);
  }
  if (/^\/notes\/[a-z0-9-]+$/.test(p)) return sendFile(res, req, path.join(ROOT, 'note.html'));   // rewrite ^/notes/([a-z0-9-]+)$ /note.html last;
  // try_files $uri $uri.html $uri/index.html =404;
  const f = fileIn(ROOT, p) || fileIn(ROOT, p + '.html') || fileIn(ROOT, path.posix.join(p, 'index.html'));
  if (f) return sendFile(res, req, f);
  sendFile(res, req, path.join(ROOT, '404.html'), 404);
}

// ---------------------------------------------------------------- server
const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://x');
  req.path = url.pathname; req.query = url.searchParams;
  const chunks = [];
  req.on('data', (c) => chunks.push(c));
  req.on('end', () => {
    res.on('finish', () => console.log(`${req.socket.remoteAddress} "${req.method} ${req.url}" ${res.statusCode}`));
    if (!req.path.startsWith('/api/') && !req.path.startsWith('/internal/')) {
      if (req.method !== 'GET' && req.method !== 'HEAD') { res.writeHead(405, { Server: 'nginx', 'Content-Type': 'text/html' }); return res.end('<html><head><title>405 Not Allowed</title></head><body><center><h1>405 Not Allowed</h1></center><hr><center>nginx</center></body></html>\n'); }
      return serveStatic(req, res);
    }
    // CORS for the handbook site on another origin (CORS_ORIGINS); same-origin pages need none of it.
    const origin = req.headers.origin;
    req.cors = { Vary: 'Origin', ...(origin && CORS_ORIGINS.includes(origin) && { 'Access-Control-Allow-Origin': origin, 'Access-Control-Expose-Headers': 'ETag, Location' }) };
    if (req.method === 'OPTIONS') {
      res.writeHead(204, { Server: 'nginx', ...req.cors, ...(req.cors['Access-Control-Allow-Origin'] && {
        'Access-Control-Allow-Methods': 'GET, POST, PUT, DELETE, OPTIONS', 'Access-Control-Allow-Headers': 'Content-Type, X-Api-Key, If-Match, If-None-Match', 'Access-Control-Max-Age': '600' }) });
      return res.end();
    }
    req.json = () => {
      if (!/^application\/json/i.test(req.headers['content-type'] || '')) throw new ApiError(415, 'unsupported_media_type', 'Send JSON with Content-Type: application/json');
      try { const v = JSON.parse(Buffer.concat(chunks).toString('utf8')); if (v && typeof v === 'object' && !Array.isArray(v)) return v; } catch {}
      throw new ApiError(400, 'invalid_json', 'The body is not a JSON object');
    };
    let out;
    try {
      let match, allowed = [];
      const r = routes.find((x) => { const m = x.re.exec(req.path); if (m) allowed.push(x.method); if (m && (x.method === req.method || (req.method === 'HEAD' && x.method === 'GET'))) { match = m; return true; } return false; });
      if (!r) throw allowed.length ? new ApiError(405, 'method_not_allowed', `${req.method} is not allowed here`, { Allow: allowed.join(', ') }) : new ApiError(404, 'not_found', 'No such API address');
      out = r.fn(req, Object.fromEntries(Object.entries(match.groups || {}).map(([k, v]) => [k, decodeURIComponent(v)])), res);
      if (out.streaming) return;
    } catch (e) {
      if (!(e instanceof ApiError)) console.error(e);
      const err = e instanceof ApiError ? e : new ApiError(500, 'internal', 'Internal error');
      out = { status: err.status, headers: err.headers, body: { error: err.code, message: err.message } };
    }
    const body = out.body === undefined ? '' : JSON.stringify(out.body);
    res.writeHead(out.status || 200, { Server: 'nginx', ...req.cors, ...(body && { 'Content-Type': 'application/json' }), 'Content-Length': Buffer.byteLength(body), ...out.headers });
    res.end(req.method === 'HEAD' ? undefined : body);
  });
});
server.listen(PORT, () => console.log(`notes listening on :${PORT}`));
process.on('SIGTERM', () => { for (const s of streams) s.end(); server.close(() => { db.close(); process.exit(0); }); });
