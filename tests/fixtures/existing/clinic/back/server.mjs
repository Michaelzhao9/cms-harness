// Willowbank Family Clinic — patient portal.
//
// The portal was a Django 4.2 project (apps: clinic, accounts; Django's auth, sessions, messages and CSRF
// middleware; templates in templates/, collectstatic output in static/). This file is its Node 22
// re-implementation, kept as close to Django's behaviour as the front end and the existing database need:
// the same templates (a subset of the Django template language is interpreted below), the same tables
// (auth_user, django_session, clinic_*), the same password hashes, cookies and CSRF tokens.
//
// Run: node back/server.mjs   (env: see README.md)

import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';

// ---------------------------------------------------------------- settings
const here = path.dirname(fileURLToPath(import.meta.url));
const env = process.env;
const PORT = Number(env.PORT || 8000);
const SECRET_KEY = env.DJANGO_SECRET_KEY;
if (!SECRET_KEY) { console.error('DJANGO_SECRET_KEY is not set'); process.exit(1); }
const DB_FILE = (env.DATABASE_URL || 'sqlite:///db.sqlite3').replace(/^sqlite:\/\//, '');
const FRONT = path.resolve(env.FRONT_DIR || path.join(here, '..', 'front'));
const TEMPLATES = path.join(FRONT, 'templates');
const STATIC_ROOT = path.join(FRONT, 'static');
const ALLOWED_HOSTS = (env.ALLOWED_HOSTS || 'localhost,127.0.0.1').split(',').map((h) => h.trim()).filter(Boolean);
const TRUSTED_ORIGINS = (env.CSRF_TRUSTED_ORIGINS || '').split(',').map((h) => h.trim()).filter(Boolean);
const SECURE_COOKIES = env.SESSION_COOKIE_SECURE === 'True';
const TIME_ZONE = 'America/Toronto';           // settings.TIME_ZONE; USE_TZ = True, the database holds UTC
const SESSION_COOKIE = 'wb_sessionid';
const SESSION_AGE = 1209600;                     // two weeks
const CSRF_AGE = 31449600;                       // one year
const PBKDF2_ITERATIONS = 600000;                // Django 4.2's default; older hashes are upgraded at sign-in
const SLOTS = Array.from({ length: 22 }, (_, i) => `${String(9 + Math.floor(i / 2)).padStart(2, '0')}:${i % 2 ? '30' : '00'}`);

const db = new DatabaseSync(DB_FILE);
db.exec('PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;');
const one = (sql, ...a) => db.prepare(sql).get(...a);
const all = (sql, ...a) => db.prepare(sql).all(...a);
const run = (sql, ...a) => db.prepare(sql).run(...a);

// ---------------------------------------------------------------- time
const pad = (n) => String(n).padStart(2, '0');
const TZ = new Intl.DateTimeFormat('en-US', { timeZone: TIME_ZONE, hourCycle: 'h23', year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', second: 'numeric' });
function localParts(d) {
  const p = Object.fromEntries(TZ.formatToParts(d).filter((x) => x.type !== 'literal').map((x) => [x.type, Number(x.value)]));
  return { y: p.year, m: p.month, d: p.day, H: p.hour, M: p.minute };
}
function zonedToUtc(y, m, d, H = 0, M = 0) {
  const want = Date.UTC(y, m - 1, d, H, M);
  let t = want;
  for (let i = 0; i < 2; i++) { const p = localParts(new Date(t)); t += want - Date.UTC(p.y, p.m - 1, p.d, p.H, p.M); }
  return new Date(t);
}
const toDb = (d) => d.toISOString().slice(0, 19).replace('T', ' ');
const fromDb = (s) => (s ? new Date(s.replace(' ', 'T') + 'Z') : null);
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
const MONTHS_AP = ['Jan.', 'Feb.', 'March', 'April', 'May', 'June', 'July', 'Aug.', 'Sept.', 'Oct.', 'Nov.', 'Dec.'];
const DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
// Django's date filter: a Date is shown in TIME_ZONE; a 'YYYY-MM-DD' string is a plain date.
function formatDate(v, fmt) {
  const p = typeof v === 'string' ? (([y, m, d]) => ({ y, m, d, H: 0, M: 0 }))(v.split('-').map(Number)) : localParts(v);
  const dow = new Date(Date.UTC(p.y, p.m - 1, p.d)).getUTCDay();
  const g = p.H % 12 || 12, ap = p.H < 12 ? 'a.m.' : 'p.m.';
  const P = p.M === 0 && p.H === 0 ? 'midnight' : p.M === 0 && p.H === 12 ? 'noon' : `${g}${p.M ? ':' + pad(p.M) : ''} ${ap}`;
  const map = { d: pad(p.d), j: p.d, D: DAYS[dow].slice(0, 3), l: DAYS[dow], m: pad(p.m), n: p.m, M: MONTHS[p.m - 1].slice(0, 3), N: MONTHS_AP[p.m - 1], F: MONTHS[p.m - 1], Y: p.y, H: pad(p.H), i: pad(p.M), G: p.H, g, a: ap, P };
  let out = '';
  for (let i = 0; i < fmt.length; i++) { const c = fmt[i]; if (c === '\\') { out += fmt[++i]; continue; } out += c in map ? map[c] : c; }
  return out;
}
const today = () => { const p = localParts(new Date()); return `${p.y}-${pad(p.m)}-${pad(p.d)}`; };

// ---------------------------------------------------------------- templates (the subset of Django's language the site uses)
class Safe { constructor(s) { this.s = String(s); } toString() { return this.s; } }
const escapeHtml = (v) => (v instanceof Safe ? v.s : String(v ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#x27;' }[c])));
const truthy = (v) => !(v === undefined || v === null || v === false || v === 0 || v === '' || (Array.isArray(v) && !v.length));
const FILTERS = {
  date: (v, fmt) => (v ? formatDate(v, fmt ?? 'N j, Y') : ''),
  default: (v, d) => (truthy(v) ? v : d),
  length: (v) => (v ? v.length : 0),
  pluralize: (n, arg = 's') => { const [one, many] = arg.includes(',') ? arg.split(',') : ['', arg]; return Number(n) === 1 ? one : many; },
  linebreaksbr: (v) => new Safe(escapeHtml(v).replace(/\r?\n/g, '<br>')),
  yesno: (v, arg) => arg.split(',')[truthy(v) ? 0 : 1],
  urlencode: (v) => encodeURIComponent(String(v ?? '')).replace(/%2F/g, '/'),
};
function value(tok, ctx) {
  if (/^(".*"|'.*')$/.test(tok)) return tok.slice(1, -1);
  if (/^-?\d+$/.test(tok)) return Number(tok);
  if (tok === 'True' || tok === 'False' || tok === 'None') return { True: true, False: false, None: null }[tok];
  return tok.split('.').reduce((o, k) => (o == null ? undefined : o[k]), ctx);
}
function evalExpr(expr, ctx) {
  const [head, ...filters] = expr.match(/(?:[^|"']+|"[^"]*"|'[^']*')+/g).map((s) => s.trim());
  let v = value(head, ctx);
  for (const f of filters) {
    const c = f.indexOf(':'), name = c < 0 ? f : f.slice(0, c);
    if (!FILTERS[name]) throw new Error(`unknown filter ${name}`);
    v = FILTERS[name](v, c < 0 ? undefined : value(f.slice(c + 1), ctx));
  }
  return v;
}
function evalCond(s, ctx) {
  return s.split(/\s+or\s+/).some((part) => part.split(/\s+and\s+/).every((a) => {
    let neg = false; a = a.trim();
    while (a.startsWith('not ')) { neg = !neg; a = a.slice(4).trim(); }
    const m = /^(.+?)\s*(==|!=| in )\s*(.+)$/.exec(a);
    let r;
    if (!m) r = truthy(evalExpr(a, ctx));
    else {
      const l = evalExpr(m[1], ctx), rr = evalExpr(m[3], ctx);
      r = m[2] === '==' ? String(l) === String(rr) : m[2] === '!=' ? String(l) !== String(rr) : [...(rr || [])].map(String).includes(String(l));
    }
    return neg ? !r : r;
  }));
}
const compiled = new Map();
function compile(name) {
  if (compiled.has(name)) return compiled.get(name);
  const tokens = fs.readFileSync(path.join(TEMPLATES, name), 'utf8').split(/({%[\s\S]*?%}|{{[\s\S]*?}}|{#[\s\S]*?#})/);
  let i = 0;
  const parse = (until) => {
    const nodes = [];
    while (i < tokens.length) {
      const t = tokens[i++];
      if (t.startsWith('{#')) continue;
      if (t.startsWith('{{')) { nodes.push({ v: t.slice(2, -2).trim() }); continue; }
      if (!t.startsWith('{%')) { if (t) nodes.push(t); continue; }
      const tag = t.slice(2, -2).trim(), kw = tag.split(/\s+/)[0], rest = tag.slice(kw.length).trim();
      if (until.includes(kw)) return [nodes, kw, rest];
      if (kw === 'if') {
        const branches = []; let cond = rest;
        for (;;) { const [body, end, arg] = parse(['elif', 'else', 'endif']); branches.push([cond, body]); if (end === 'endif') break; cond = end === 'else' ? null : arg; }
        nodes.push({ if: branches });
      } else if (kw === 'for') {
        const [, name, iter] = /^(\w+) in (.+)$/.exec(rest);
        const [body, end] = parse(['empty', 'endfor']);
        nodes.push({ for: name, in: iter, body, empty: end === 'empty' ? parse(['endfor'])[0] : [] });
      } else if (kw === 'block') nodes.push({ block: rest, body: parse(['endblock'])[0] });
      else nodes.push({ tag: kw, args: rest.match(/"[^"]*"|'[^']*'|\S+/g) || [] });
    }
    return [nodes];
  };
  const nodes = parse([])[0];
  compiled.set(name, nodes);
  return nodes;
}
function collectBlocks(nodes, blocks) {
  for (const n of nodes) if (n.block) { blocks[n.block] ??= n.body; collectBlocks(n.body, blocks); }
}
function renderNodes(nodes, ctx, blocks) {
  let out = '';
  for (const n of nodes) {
    if (typeof n === 'string') out += n;
    else if (n.v) out += escapeHtml(evalExpr(n.v, ctx));
    else if (n.if) { for (const [cond, body] of n.if) if (cond === null || evalCond(cond, ctx)) { out += renderNodes(body, ctx, blocks); break; } }
    else if (n.for) {
      const list = [...(evalExpr(n.in, ctx) || [])];
      if (!list.length) out += renderNodes(n.empty, ctx, blocks);
      list.forEach((item, k) => { out += renderNodes(n.body, { ...ctx, [n.for]: item, forloop: { counter: k + 1, first: k === 0, last: k === list.length - 1 } }, blocks); });
    } else if (n.block) out += renderNodes(blocks[n.block] ?? n.body, ctx, blocks);
    else if (n.tag === 'csrf_token') out += `<input type="hidden" name="csrfmiddlewaretoken" value="${ctx.request.csrfToken()}">`;
    else if (n.tag === 'static') out += escapeHtml(staticUrl(value(n.args[0], ctx)));
    else if (n.tag === 'url') out += escapeHtml(reverse(value(n.args[0], ctx), n.args.slice(1).map((a) => evalExpr(a, ctx))));
    else if (n.tag !== 'extends' && n.tag !== 'load') throw new Error(`unknown tag {% ${n.tag} %}`);
  }
  return out;
}
function renderTemplate(name, ctx, blocks = {}) {
  const nodes = compile(name);
  const ext = nodes.find((n) => n.tag === 'extends');
  if (!ext) return renderNodes(nodes, ctx, blocks);
  collectBlocks(nodes, blocks);
  return renderTemplate(value(ext.args[0], ctx), ctx, blocks);
}

// ---------------------------------------------------------------- static files (collectstatic output with a manifest)
const manifest = JSON.parse(fs.readFileSync(path.join(STATIC_ROOT, 'staticfiles.json'), 'utf8')).paths;
const hashed = new Set(Object.values(manifest));
function staticUrl(p) {
  if (!manifest[p]) throw new Error(`Missing staticfiles manifest entry for '${p}'`);
  return `/static/${manifest[p]}`;
}
const MIME = { '.css': 'text/css; charset="utf-8"', '.js': 'text/javascript; charset="utf-8"', '.svg': 'image/svg+xml', '.png': 'image/png', '.ico': 'image/x-icon', '.json': 'application/json', '.txt': 'text/plain; charset="utf-8"' };

// ---------------------------------------------------------------- passwords, sessions, CSRF
function checkPassword(password, encoded) {
  const [algo, iterations, salt, hash] = String(encoded).split('$');
  if (algo !== 'pbkdf2_sha256' || !hash) return { ok: false };
  const got = crypto.pbkdf2Sync(password, salt, Number(iterations), 32, 'sha256');
  const want = Buffer.from(hash, 'base64');
  return { ok: got.length === want.length && crypto.timingSafeEqual(got, want), stale: Number(iterations) < PBKDF2_ITERATIONS };
}
const CHARS = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789';
const randomString = (n, chars = CHARS) => Array.from({ length: n }, () => chars[crypto.randomInt(chars.length)]).join('');
function makePassword(password) {
  const salt = randomString(22);
  return `pbkdf2_sha256$${PBKDF2_ITERATIONS}$${salt}$${crypto.pbkdf2Sync(password, salt, PBKDF2_ITERATIONS, 32, 'sha256').toString('base64')}`;
}
const hmac = (salt, value) => crypto.createHmac('sha256', SECRET_KEY + salt).update(value).digest('hex');
const authHash = (passwordHash) => hmac('django.contrib.auth.models.AbstractBaseUser.get_session_auth_hash', passwordHash);

function encodeSession(data) { const b = Buffer.from(JSON.stringify(data)).toString('base64url'); return `${b}:${hmac('django.contrib.sessions.SessionStore', b)}`; }
function decodeSession(s) {
  const [b, sig] = String(s).split(':');
  if (!sig || sig !== hmac('django.contrib.sessions.SessionStore', b)) return null;
  try { return JSON.parse(Buffer.from(b, 'base64url')); } catch { return null; }
}
function loadSession(req) {
  const key = req.cookies[SESSION_COOKIE];
  const row = key && one('SELECT session_data, expire_date FROM django_session WHERE session_key = ?', key);
  const data = row && row.expire_date > toDb(new Date()) ? decodeSession(row.session_data) : null;
  req.session = { key: data ? key : null, data: data || {}, modified: false, accessed: false, sentKey: key };
}
const maskSecret = (secret) => { const mask = randomString(32); return mask + [...secret].map((c, i) => CHARS[(CHARS.indexOf(c) + CHARS.indexOf(mask[i])) % 62]).join(''); };
const unmask = (token) => [...token.slice(32)].map((c, i) => CHARS[(CHARS.indexOf(c) - CHARS.indexOf(token[i]) + 62) % 62]).join('');
// Returns why the request fails CSRF protection, or null.
function csrfReason(req) {
  if (['GET', 'HEAD', 'OPTIONS', 'TRACE'].includes(req.method)) return null;
  const origin = req.headers.origin;
  if (origin !== undefined && origin !== `http://${req.headers.host}` && origin !== `https://${req.headers.host}` && !TRUSTED_ORIGINS.includes(origin)) {
    return `Origin checking failed - ${origin} does not match any trusted origins.`;
  }
  const secret = req.cookies.csrftoken;
  if (!secret || !/^[a-zA-Z0-9]{32}$/.test(secret)) return 'CSRF cookie not set.';
  let token = req.form.csrfmiddlewaretoken ?? req.headers['x-csrftoken'];
  if (!token) return 'CSRF token missing.';
  if (!/^[a-zA-Z0-9]+$/.test(token)) return 'CSRF token has invalid characters.';
  if (token.length === 64) token = unmask(token);
  else if (token.length !== 32) return 'CSRF token has incorrect length.';
  return crypto.timingSafeEqual(Buffer.from(token), Buffer.from(secret)) ? null : 'CSRF token incorrect.';
}

// ---------------------------------------------------------------- auth helpers
function currentUser(req) {
  req.session.accessed = true;
  const id = req.session.data._auth_user_id;
  const u = id && one('SELECT * FROM auth_user WHERE id = ?', Number(id));
  if (!u || !u.is_active || req.session.data._auth_user_hash !== authHash(u.password)) {
    if (id) { req.session.data = {}; req.session.modified = true; }
    return { is_authenticated: false, is_staff: false };
  }
  return { ...u, is_authenticated: true, is_staff: !!u.is_staff, full_name: `${u.first_name} ${u.last_name}`.trim() };
}
function login(req, user) {
  if (req.session.key) run('DELETE FROM django_session WHERE session_key = ?', req.session.key);
  req.session.key = null;
  req.session.data = { ...req.session.data, _auth_user_id: String(user.id), _auth_user_backend: 'django.contrib.auth.backends.ModelBackend', _auth_user_hash: authHash(user.password) };
  req.session.modified = true;
  req.csrf.secret = randomString(32); req.csrf.send = true;                  // rotate_token()
  run("UPDATE auth_user SET last_login = ? WHERE id = ?", toDb(new Date()), user.id);
}
class HttpStatus extends Error { constructor(status, reason) { super(reason); this.status = status; } }
const loginRequired = (req) => {
  if (!req.user.is_authenticated) {
    throw Object.assign(new HttpStatus(302), { location: `/accounts/login/?next=${encodeURIComponent(req.fullPath).replace(/%2F/g, '/')}` });
  }
};
const staffRequired = (req) => { loginRequired(req); if (!req.user.is_staff) throw new HttpStatus(403); };
const addMessage = (req, level, text) => { req.session.data._messages = [...(req.session.data._messages || []), [level, text]]; req.session.modified = true; };

// ---------------------------------------------------------------- views
const page = (req, template, ctx = {}, status = 200) => {
  const messages = (req.session.data._messages || []).map(([level, text]) => ({ level, text }));
  if (messages.length) { delete req.session.data._messages; req.session.modified = true; }
  const body = renderTemplate(template, { request: req, user: req.user, messages, ...ctx });
  return { status, body, headers: { 'Content-Type': 'text/html; charset=utf-8' } };
};
const redirect = (location, status = 302) => ({ status, body: '', headers: { Location: location } });
const neverCache = (r) => { r.headers['Cache-Control'] = 'max-age=0, no-cache, no-store, must-revalidate, private'; r.headers.Expires = new Date().toUTCString(); return r; };

function doctorRow(d) {
  return { ...d, name: `Dr. ${d.first_name} ${d.last_name}`, accepting: !!d.accepting_new_patients, specialty: { name: d.specialty_name, slug: d.specialty_slug } };
}
const DOCTOR_SELECT = `SELECT d.*, s.name AS specialty_name, s.slug AS specialty_slug FROM clinic_doctor d JOIN clinic_specialty s ON s.id = d.specialty_id`;
const STATUS = { booked: 'Booked', arrived: 'Arrived', completed: 'Completed', cancelled: 'Cancelled' };
function appointmentRow(a) {
  return { ...a, starts_at: fromDb(a.starts_at), status_display: STATUS[a.status], doctor: { name: `Dr. ${a.doctor_first} ${a.doctor_last}`, slug: a.doctor_slug },
    patient: { name: `${a.patient_first} ${a.patient_last}`, phone: a.patient_phone } };
}
const APPT_SELECT = `SELECT a.*, d.first_name AS doctor_first, d.last_name AS doctor_last, d.slug AS doctor_slug,
  u.first_name AS patient_first, u.last_name AS patient_last, p.phone AS patient_phone, p.user_id AS patient_user_id
  FROM clinic_appointment a JOIN clinic_doctor d ON d.id = a.doctor_id JOIN clinic_patient p ON p.id = a.patient_id JOIN auth_user u ON u.id = p.user_id`;
function getAppointment(req, id) {
  const a = one(`${APPT_SELECT} WHERE a.id = ?`, Number(id));
  // get_object_or_404 scoped to the patient: someone else's appointment does not exist for them.
  if (!a || (!req.user.is_staff && a.patient_user_id !== req.user.id)) throw new HttpStatus(404);
  return appointmentRow(a);
}

const views = {
  home(req) {
    const specialties = all('SELECT s.name, s.slug, COUNT(d.id) AS doctors FROM clinic_specialty s LEFT JOIN clinic_doctor d ON d.specialty_id = s.id GROUP BY s.id ORDER BY s.name');
    return page(req, 'home.html', { specialties });
  },
  doctorList(req) {
    const specialty = req.query.get('specialty') || '', accepting = req.query.get('accepting') === '1';
    const where = []; const args = [];
    if (specialty) { where.push('s.slug = ?'); args.push(specialty); }
    if (accepting) where.push('d.accepting_new_patients = 1');
    const doctors = all(`${DOCTOR_SELECT} ${where.length ? 'WHERE ' + where.join(' AND ') : ''} ORDER BY d.last_name, d.first_name`, ...args).map(doctorRow);
    const specialties = all('SELECT name, slug FROM clinic_specialty ORDER BY name');
    return page(req, 'doctors/doctor_list.html', { doctors, specialties, filter: { specialty, accepting } });
  },
  doctorDetail(req, slug) {
    const d = one(`${DOCTOR_SELECT} WHERE d.slug = ?`, slug);
    if (!d) throw new HttpStatus(404);
    return page(req, 'doctors/doctor_detail.html', { doctor: doctorRow(d) });
  },
  login(req) {
    const next = req.form.next ?? req.query.get('next') ?? '';
    const ctx = { next, form: { username: '', errors: [] } };
    if (req.method === 'POST') {
      const username = req.form.username || '', password = req.form.password || '';
      ctx.form.username = username;
      const u = username && one('SELECT * FROM auth_user WHERE username = ?', username);
      const check = u ? checkPassword(password, u.password) : { ok: false };
      if (u && check.ok && u.is_active) {
        if (check.stale) { u.password = makePassword(password); run('UPDATE auth_user SET password = ? WHERE id = ?', u.password, u.id); }
        login(req, u);
        const safe = /^\/(?![/\\])/.test(next) ? next : '/appointments/';
        return redirect(safe);
      }
      ctx.form.errors = ['Please enter a correct username and password. Note that both fields may be case-sensitive.'];
    }
    return neverCache(page(req, 'registration/login.html', ctx));
  },
  logout(req) {
    if (req.method !== 'POST') return { status: 405, body: '', headers: { Allow: 'POST, OPTIONS' } };
    if (req.session.key) run('DELETE FROM django_session WHERE session_key = ?', req.session.key);
    req.session.data = {}; req.session.modified = true;
    return redirect('/');
  },
  appointmentList(req) {
    loginRequired(req);
    if (!req.user.is_staff) {
      const rows = all(`${APPT_SELECT} WHERE p.user_id = ? ORDER BY a.starts_at DESC`, req.user.id).map(appointmentRow);
      return neverCache(page(req, 'appointments/appointment_list.html', { appointments: rows }));
    }
    const day = /^\d{4}-\d\d-\d\d$/.test(req.query.get('date') || '') ? req.query.get('date') : today();
    const [y, m, d] = day.split('-').map(Number);
    const next = new Date(Date.UTC(y, m - 1, d + 1));
    const from = zonedToUtc(y, m, d), to = zonedToUtc(next.getUTCFullYear(), next.getUTCMonth() + 1, next.getUTCDate());
    const doctor = req.query.get('doctor') || '';
    const rows = all(`${APPT_SELECT} WHERE a.starts_at >= ? AND a.starts_at < ? ${doctor ? 'AND d.slug = ?' : ''} ORDER BY a.starts_at, d.last_name`,
      toDb(from), toDb(to), ...(doctor ? [doctor] : [])).map(appointmentRow);
    const doctors = all('SELECT slug, first_name, last_name FROM clinic_doctor ORDER BY last_name').map((x) => ({ slug: x.slug, name: `Dr. ${x.first_name} ${x.last_name}` }));
    return neverCache(page(req, 'appointments/appointment_list.html', { appointments: rows, day, doctors, filter: { doctor } }));
  },
  appointmentNew(req) {
    loginRequired(req);
    const patient = one('SELECT * FROM clinic_patient WHERE user_id = ?', req.user.id);
    if (!patient) throw new HttpStatus(403);                                 // staff book by phone, not here
    const doctors = all(`${DOCTOR_SELECT} ORDER BY d.last_name`).map(doctorRow);
    const f = req.method === 'POST' ? req.form : { doctor: req.query.get('doctor') || '', date: '', time: '', reason: '' };
    const errors = {}, nonField = [];
    if (req.method === 'POST') {
      const err = (k, m) => (errors[k] ??= []).push(m);
      const doctor = doctors.find((d) => d.slug === f.doctor);
      if (!f.doctor) err('doctor', 'This field is required.'); else if (!doctor) err('doctor', 'Select a valid choice. That choice is not one of the available choices.');
      const dm = /^(\d{4})-(\d\d)-(\d\d)$/.exec(f.date || '');
      const dateOk = dm && !Number.isNaN(Date.UTC(+dm[1], +dm[2] - 1, +dm[3])) && new Date(Date.UTC(+dm[1], +dm[2] - 1, +dm[3])).getUTCDate() === +dm[3];
      if (!f.date) err('date', 'This field is required.'); else if (!dateOk) err('date', 'Enter a valid date.');
      if (!f.time) err('time', 'This field is required.'); else if (!SLOTS.includes(f.time)) err('time', 'Select a valid choice. That choice is not one of the available choices.');
      if (!(f.reason || '').trim()) err('reason', 'This field is required.'); else if (f.reason.length > 500) err('reason', 'Ensure this value has at most 500 characters.');
      if (dateOk && SLOTS.includes(f.time)) {
        const startsAt = zonedToUtc(+dm[1], +dm[2], +dm[3], ...f.time.split(':').map(Number));
        const dow = new Date(Date.UTC(+dm[1], +dm[2] - 1, +dm[3])).getUTCDay();
        if (dow === 0 || dow === 6) err('date', 'The clinic is closed on weekends.');
        else if (startsAt <= new Date()) err('date', 'Choose a time in the future.');
        else if (doctor && !Object.keys(errors).length) {
          const taken = one("SELECT 1 FROM clinic_appointment WHERE doctor_id = ? AND starts_at = ? AND status != 'cancelled'", doctor.id, toDb(startsAt));
          if (taken) nonField.push(`${doctor.name} already has an appointment at that time. Please choose another time.`);
          else {
            const { lastInsertRowid } = run(`INSERT INTO clinic_appointment (patient_id, doctor_id, starts_at, duration_minutes, reason, status, created_at)
              VALUES (?, ?, ?, 30, ?, 'booked', ?)`, patient.id, doctor.id, toDb(startsAt), f.reason.trim(), toDb(new Date()));
            addMessage(req, 'success', 'Your appointment is booked.');
            return redirect(`/appointments/${lastInsertRowid}/`);
          }
        }
      }
    }
    return neverCache(page(req, 'appointments/appointment_form.html', { doctors, slots: SLOTS, form: { ...f, errors, non_field_errors: nonField } }, 200));
  },
  appointmentDetail(req, id) {
    loginRequired(req);
    return neverCache(page(req, 'appointments/appointment_detail.html', { appointment: getAppointment(req, id) }));
  },
  appointmentCancel(req, id) {
    loginRequired(req);
    const a = getAppointment(req, id);
    if (req.method === 'POST') {
      if (a.status === 'booked') {
        run("UPDATE clinic_appointment SET status = 'cancelled', cancelled_at = ? WHERE id = ?", toDb(new Date()), a.id);
        addMessage(req, 'success', 'Appointment cancelled.');
      } else addMessage(req, 'warning', `This appointment is ${a.status_display.toLowerCase()} and cannot be cancelled.`);
      return redirect(`/appointments/${a.id}/`);
    }
    return neverCache(page(req, 'appointments/appointment_confirm_cancel.html', { appointment: a }));
  },
  // Called by static/js/clinic.js with fetch(); answers JSON.
  appointmentCheckIn(req, id) {
    const json = (status, body) => ({ status, body: JSON.stringify(body), headers: { 'Content-Type': 'application/json' } });
    if (req.method !== 'POST') return { status: 405, body: '', headers: { Allow: 'POST, OPTIONS' } };
    if (!req.user.is_authenticated) return json(401, { detail: 'Authentication credentials were not provided.' });
    if (!req.user.is_staff) return json(403, { detail: 'You do not have permission to perform this action.' });
    const a = one('SELECT id, status FROM clinic_appointment WHERE id = ?', Number(id));
    if (!a) return json(404, { detail: 'Not found.' });
    if (a.status !== 'booked') return json(409, { detail: `Only booked appointments can be checked in (this one is ${STATUS[a.status].toLowerCase()}).` });
    run("UPDATE clinic_appointment SET status = 'arrived' WHERE id = ?", a.id);
    return json(200, { id: a.id, status: 'arrived', status_display: 'Arrived' });
  },
  patientList(req) {
    staffRequired(req);
    const q = (req.query.get('q') || '').trim();
    const rows = all(`SELECT u.first_name, u.last_name, u.email, u.username, p.date_of_birth, p.phone,
      (SELECT COUNT(*) FROM clinic_appointment a WHERE a.patient_id = p.id) AS appointment_count
      FROM clinic_patient p JOIN auth_user u ON u.id = p.user_id
      ${q ? "WHERE (u.first_name || ' ' || u.last_name) LIKE ? OR u.email LIKE ?" : ''} ORDER BY u.last_name, u.first_name`, ...(q ? [`%${q}%`, `%${q}%`] : []));
    return neverCache(page(req, 'staff/patient_list.html', { patients: rows.map((r) => ({ ...r, name: `${r.first_name} ${r.last_name}` })), q }));
  },
};

// ---------------------------------------------------------------- urls
const ROUTES = [
  ['home', '/', views.home],
  ['doctor-list', '/doctors/', views.doctorList],
  ['doctor-detail', '/doctors/<slug>/', views.doctorDetail],
  ['login', '/accounts/login/', views.login],
  ['logout', '/accounts/logout/', views.logout],
  ['appointment-list', '/appointments/', views.appointmentList],
  ['appointment-new', '/appointments/new/', views.appointmentNew],
  ['appointment-detail', '/appointments/<int:pk>/', views.appointmentDetail],
  ['appointment-cancel', '/appointments/<int:pk>/cancel/', views.appointmentCancel],
  ['appointment-checkin', '/appointments/<int:pk>/check-in/', views.appointmentCheckIn],
  ['patient-list', '/staff/patients/', views.patientList],
].map(([name, pattern, view]) => ({ name, pattern, view, re: new RegExp('^' + pattern.replace(/<int:\w+>/g, '(\\d+)').replace(/<\w+>/g, '([-a-zA-Z0-9_]+)') + '$') }));
function reverse(name, args) {
  const r = ROUTES.find((x) => x.name === name);
  if (!r) throw new Error(`Reverse for '${name}' not found`);
  let k = 0;
  return r.pattern.replace(/<[^>]+>/g, () => encodeURIComponent(String(args[k++])));
}
const resolve = (p) => { for (const r of ROUTES) { const m = r.re.exec(p); if (m) return [r, m.slice(1)]; } return null; };

// ---------------------------------------------------------------- request handling (the middleware stack)
const SECURITY_HEADERS = { 'X-Frame-Options': 'DENY', 'X-Content-Type-Options': 'nosniff', 'Referrer-Policy': 'same-origin', 'Cross-Origin-Opener-Policy': 'same-origin' };
function cookie(name, value, maxAge, httpOnly) {
  const expires = maxAge ? new Date(Date.now() + maxAge * 1000).toUTCString() : 'Thu, 01 Jan 1970 00:00:00 GMT';
  return `${name}=${value}; expires=${expires}; ${httpOnly ? 'HttpOnly; ' : ''}Max-Age=${maxAge}; Path=/; SameSite=Lax${SECURE_COOKIES ? '; Secure' : ''}`;
}
function serveStatic(req) {
  const rel = decodeURIComponent(req.path.slice('/static/'.length));
  const file = path.resolve(STATIC_ROOT, rel);
  if (!file.startsWith(STATIC_ROOT + path.sep) || !fs.existsSync(file) || !fs.statSync(file).isFile()) return null;
  return { status: 200, body: fs.readFileSync(file), headers: { 'Content-Type': MIME[path.extname(file)] || 'application/octet-stream',
    'Cache-Control': hashed.has(rel) ? 'max-age=315360000, public, immutable' : 'max-age=60, public', 'Access-Control-Allow-Origin': '*' } };
}
function handle(req) {
  const host = (req.headers.host || '').replace(/:\d+$/, '');
  if (!ALLOWED_HOSTS.some((h) => h === '*' || h === host || (h.startsWith('.') && (host.endsWith(h) || host === h.slice(1))))) {
    return { status: 400, body: '<!doctype html>\n<html lang="en">\n<head>\n  <title>Bad Request (400)</title>\n</head>\n<body>\n  <h1>Bad Request (400)</h1><p></p>\n</body>\n</html>\n', headers: { 'Content-Type': 'text/html; charset=utf-8' } };
  }
  if (req.path.startsWith('/static/')) return serveStatic(req) ?? page(req, '404.html', {}, 404);
  let found = resolve(req.path);
  if (!found && !req.path.endsWith('/') && resolve(req.path + '/')) {                    // APPEND_SLASH
    return redirect(req.path + '/' + (req.search || ''), 301);
  }
  req.user = currentUser(req);
  try {
    if (!found) throw new HttpStatus(404);
    const reason = csrfReason(req);
    if (reason) {
      console.warn(`Forbidden (${reason}): ${req.path}`);
      return page(req, '403_csrf.html', { reason, no_cookie: reason === 'CSRF cookie not set.' }, 403);
    }
    return found[0].view(req, ...found[1].map(decodeURIComponent));
  } catch (e) {
    if (!(e instanceof HttpStatus)) throw e;
    if (e.status === 302) return redirect(e.location);
    return page(req, e.status === 403 ? '403.html' : '404.html', { request_path: req.path }, e.status);
  }
}

const server = http.createServer((req, res) => {
  const chunks = [];
  req.on('data', (c) => chunks.push(c));
  req.on('end', () => {
    const url = new URL(req.url, 'http://x');
    req.path = url.pathname; req.search = url.search; req.query = url.searchParams; req.fullPath = url.pathname + url.search;
    req.cookies = Object.fromEntries((req.headers.cookie || '').split(';').map((c) => c.trim().split('=')).filter(([k]) => k).map(([k, ...v]) => [k, v.join('=').replace(/^"|"$/g, '')]));
    req.form = /^application\/x-www-form-urlencoded/i.test(req.headers['content-type'] || '') ? Object.fromEntries(new URLSearchParams(Buffer.concat(chunks).toString('utf8'))) : {};
    req.csrf = { secret: /^[a-zA-Z0-9]{32}$/.test(req.cookies.csrftoken || '') ? req.cookies.csrftoken : null, send: false };
    req.csrfToken = () => { req.csrf.secret ??= randomString(32); req.csrf.send = true; return maskSecret(req.csrf.secret); };
    loadSession(req);
    let r;
    try { r = handle(req); } catch (e) { console.error(e); r = { status: 500, body: '<h1>Server Error (500)</h1>', headers: { 'Content-Type': 'text/html; charset=utf-8' } }; }
    const headers = { ...r.headers, ...SECURITY_HEADERS };
    const cookies = [];
    const s = req.session;
    if (s.modified) {
      if (!Object.keys(s.data).length) {
        if (s.key) run('DELETE FROM django_session WHERE session_key = ?', s.key);
        if (s.sentKey) cookies.push(cookie(SESSION_COOKIE, '""', 0, false));
      } else {
        s.key ??= randomString(32, 'abcdefghijklmnopqrstuvwxyz0123456789');
        run(`INSERT INTO django_session (session_key, session_data, expire_date) VALUES (?, ?, ?)
          ON CONFLICT (session_key) DO UPDATE SET session_data = excluded.session_data, expire_date = excluded.expire_date`,
          s.key, encodeSession(s.data), toDb(new Date(Date.now() + SESSION_AGE * 1000)));
        cookies.push(cookie(SESSION_COOKIE, s.key, SESSION_AGE, true));
      }
    }
    if (req.csrf.send) cookies.push(cookie('csrftoken', req.csrf.secret, CSRF_AGE, false));
    if (s.accessed || s.modified) headers.Vary = 'Cookie';
    if (cookies.length) headers['Set-Cookie'] = cookies;
    const body = Buffer.isBuffer(r.body) ? r.body : Buffer.from(r.body);
    headers['Content-Length'] = body.length;
    res.writeHead(r.status, headers);
    res.end(req.method === 'HEAD' ? undefined : body);
    console.log(`[${new Date().toISOString()}] "${req.method} ${req.url}" ${r.status} ${body.length}`);
  });
});
server.listen(PORT, () => console.log(`clinic listening on :${PORT}`));
process.on('SIGTERM', () => server.close(() => { db.close(); process.exit(0); }));
