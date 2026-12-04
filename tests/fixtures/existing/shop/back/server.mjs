// Quillmoor Tea Co. — shop API and static host.
//
// This started life as an Express 4 app (routes/auth.js, routes/products.js, routes/orders.js,
// middleware/auth.js, plus bcrypt, jsonwebtoken and multer from npm). When the hosting plan moved to
// a plain Node 22 image without a build step, the routes were folded into this one file and the three
// npm packages were replaced by the small implementations below. The HTTP contract the SPA relies on
// did not change: see README.md.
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
const PORT = Number(env.PORT || 3000);
const STATIC_DIR = path.resolve(env.STATIC_DIR || path.join(here, '..', 'front'));
const UPLOAD_DIR = path.resolve(env.UPLOAD_DIR || path.join(here, '..', 'uploads'));
const DB_FILE = (env.DATABASE_URL || 'file:./data/shop.db').replace(/^file:/, '');
const JWT_SECRET = env.JWT_SECRET;
const JWT_TTL = parseDuration(env.JWT_EXPIRES_IN || '7d');
const TRUST_PROXY = env.TRUST_PROXY === '1' || env.TRUST_PROXY === 'true';
const SHIPPING_CENTS = 800;            // flat rate inside Canada
const FREE_SHIPPING_FROM = 7500;       // subtotal from which shipping is free
const MAX_UPLOAD = 5 * 1024 * 1024;

if (!JWT_SECRET) { console.error('JWT_SECRET is not set'); process.exit(1); }

const db = new DatabaseSync(DB_FILE);
db.exec('PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;');

// ---------------------------------------------------------------- bcrypt (replaces the npm "bcrypt" package)
// Blowfish's initial P-array and S-boxes are the hexadecimal digits of pi after the point.
function piWords(n) {
  const bits = BigInt(n * 32 + 64), one = 1n << bits;
  const atan = (x) => {
    let sum = 0n, term = one / x, k = 1n, sign = 1n; const xx = x * x;
    while (term) { sum += sign * (term / k); term /= xx; k += 2n; sign = -sign; }
    return sum;
  };
  let frac = 16n * atan(5n) - 4n * atan(239n) - 3n * one;
  const out = new Int32Array(n);
  for (let i = 0; i < n; i++) { frac <<= 32n; out[i] = Number(BigInt.asIntN(32, frac >> bits)); frac &= one - 1n; }
  return out;
}
const BF_INIT = piWords(18 + 1024);
const B64 = './ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789';
function b64enc(buf, len) {
  let s = '';
  for (let i = 0; i < len; i += 3) {
    const c = (buf[i] << 16) | ((i + 1 < len ? buf[i + 1] : 0) << 8) | (i + 2 < len ? buf[i + 2] : 0);
    s += B64[c >> 18 & 63] + B64[c >> 12 & 63] + (i + 1 < len ? B64[c >> 6 & 63] : '') + (i + 2 < len ? B64[c & 63] : '');
  }
  return s;
}
function b64dec(str, len) {
  const out = Buffer.alloc(len); let bits = 0, acc = 0, o = 0;
  for (const ch of str) {
    acc = (acc << 6) | B64.indexOf(ch); bits += 6;
    if (bits >= 8) { bits -= 8; if (o < len) out[o++] = (acc >> bits) & 255; }
  }
  return out;
}
function bcryptRaw(password, salt, cost) {
  const P = BF_INIT.slice(0, 18), S = BF_INIT.slice(18);
  const key = Buffer.concat([Buffer.from(password, 'utf8'), Buffer.from([0])]).subarray(0, 72);
  const lr = new Int32Array(2);
  const F = (x) => ((S[x >>> 24] + S[256 | (x >>> 16 & 255)]) ^ S[512 | (x >>> 8 & 255)]) + S[768 | (x & 255)];
  const encipher = () => {
    let l = lr[0] ^ P[0], r = lr[1];
    for (let i = 1; i <= 16; i += 2) { r ^= F(l) ^ P[i]; l ^= F(r) ^ P[i + 1]; }
    lr[0] = r ^ P[17]; lr[1] = l;
  };
  const stream = (buf) => {
    let pos = 0;
    return () => { let w = 0; for (let i = 0; i < 4; i++) { w = (w << 8) | buf[pos]; pos = (pos + 1) % buf.length; } return w; };
  };
  const expand = (keybuf, data) => {
    const k = stream(keybuf);
    for (let i = 0; i < 18; i++) P[i] ^= k();
    const d = data && stream(data); lr[0] = 0; lr[1] = 0;
    for (const [box, n] of [[P, 18], [S, 1024]]) {
      for (let i = 0; i < n; i += 2) { if (d) { lr[0] ^= d(); lr[1] ^= d(); } encipher(); box[i] = lr[0]; box[i + 1] = lr[1]; }
    }
  };
  expand(key, salt);
  for (let i = 0; i < 2 ** cost; i++) { expand(key); expand(salt); }
  const ctext = Int32Array.of(0x4f727068, 0x65616e42, 0x65686f6c, 0x64657253, 0x63727944, 0x6f756274); // "OrpheanBeholderScryDoubt"
  for (let j = 0; j < 6; j += 2) {
    lr[0] = ctext[j]; lr[1] = ctext[j + 1];
    for (let i = 0; i < 64; i++) encipher();
    ctext[j] = lr[0]; ctext[j + 1] = lr[1];
  }
  const out = Buffer.alloc(24);
  for (let i = 0; i < 6; i++) out.writeInt32BE(ctext[i], i * 4);
  return out;
}
function bcryptHash(password, cost = 10) {
  const salt = crypto.randomBytes(16);
  return `$2b$${String(cost).padStart(2, '0')}$${b64enc(salt, 16)}${b64enc(bcryptRaw(password, salt, cost), 23)}`;
}
// Accepts $2a$, $2b$ and the $2y$ hashes carried over from the old PHP shop.
function bcryptVerify(password, hash) {
  const m = /^\$(2[aby])\$(\d\d)\$([./A-Za-z0-9]{22})([./A-Za-z0-9]{31})$/.exec(hash || '');
  if (!m) return false;
  const got = Buffer.from(b64enc(bcryptRaw(password, b64dec(m[3], 16), Number(m[2])), 23));
  return crypto.timingSafeEqual(got, Buffer.from(m[4]));
}

// ---------------------------------------------------------------- JWT, HS256 (replaces "jsonwebtoken")
const b64url = (v) => Buffer.from(typeof v === 'string' ? v : JSON.stringify(v)).toString('base64url');
function parseDuration(s) {
  const m = /^(\d+)\s*([smhd]?)$/.exec(String(s));
  if (!m) throw new Error(`bad duration ${s}`);
  return Number(m[1]) * { '': 1, s: 1, m: 60, h: 3600, d: 86400 }[m[2]];
}
function signToken(user) {
  const iat = Math.floor(Date.now() / 1000);
  const head = b64url({ alg: 'HS256', typ: 'JWT' });
  const body = b64url({ sub: String(user.id), email: user.email, role: user.role, iat, exp: iat + JWT_TTL });
  const sig = crypto.createHmac('sha256', JWT_SECRET).update(`${head}.${body}`).digest('base64url');
  return `${head}.${body}.${sig}`;
}
function verifyToken(token) {
  const [head, body, sig] = token.split('.');
  if (!head || !body || !sig) throw new HttpError(401, 'invalid_token', 'Malformed token');
  let header, claims;
  try { header = JSON.parse(Buffer.from(head, 'base64url')); claims = JSON.parse(Buffer.from(body, 'base64url')); }
  catch { throw new HttpError(401, 'invalid_token', 'Malformed token'); }
  const want = crypto.createHmac('sha256', JWT_SECRET).update(`${head}.${body}`).digest();
  const got = Buffer.from(sig, 'base64url');
  if (header.alg !== 'HS256' || got.length !== want.length || !crypto.timingSafeEqual(got, want)) {
    throw new HttpError(401, 'invalid_token', 'Invalid token signature');
  }
  if (typeof claims.exp === 'number' && claims.exp * 1000 <= Date.now()) throw new HttpError(401, 'token_expired', 'Token has expired');
  return claims;
}

// ---------------------------------------------------------------- tiny Express-like router
class HttpError extends Error {
  constructor(status, code, message, details) { super(message); this.status = status; this.code = code; this.details = details; }
}
const routes = [];
const route = (method, pattern, ...handlers) => {
  const keys = [];
  const re = new RegExp('^' + pattern.replace(/:(\w+)/g, (_, k) => { keys.push(k); return '([^/]+)'; }) + '/?$');
  routes.push({ method, re, keys, handlers });
};

function send(res, status, body, headers = {}) {
  const isJson = typeof body !== 'string' && !Buffer.isBuffer(body);
  const data = isJson ? JSON.stringify(body) : body;
  res.writeHead(status, { 'X-Powered-By': 'Express', ...(isJson && { 'Content-Type': 'application/json; charset=utf-8' }), 'Content-Length': Buffer.byteLength(data), ...headers });
  res.end(res.req.method === 'HEAD' ? undefined : data);
}

function origin(req) {
  const proto = (TRUST_PROXY && req.headers['x-forwarded-proto']?.split(',')[0].trim()) || 'http';
  return `${proto}://${req.headers.host}`;
}

// ---------------------------------------------------------------- middleware
function auth(req) {
  const h = req.headers.authorization || '';
  const m = /^Bearer\s+(\S+)$/i.exec(h);
  if (!m) throw new HttpError(401, 'unauthorized', 'Authentication required');
  const claims = verifyToken(m[1]);
  const user = db.prepare('SELECT * FROM users WHERE id = ? AND deleted_at IS NULL').get(Number(claims.sub));
  if (!user) throw new HttpError(401, 'invalid_token', 'Account no longer exists');
  req.user = user;
}
const requireRole = (role) => (req) => {
  if (req.user.role !== role) throw new HttpError(403, 'forbidden', 'You do not have permission to do this');
};

function pagination(req, defaultPer = 12) {
  const page = req.query.has('page') ? Number(req.query.get('page')) : 1;
  const per = req.query.has('per_page') ? Number(req.query.get('per_page')) : defaultPer;
  if (!Number.isInteger(page) || page < 1 || !Number.isInteger(per) || per < 1 || per > 48) {
    throw new HttpError(400, 'invalid_pagination', 'page must be a positive integer and per_page between 1 and 48');
  }
  return { page, per, offset: (page - 1) * per };
}
function pageHeaders(req, { page, per }, total) {
  const last = Math.max(1, Math.ceil(total / per));
  const link = (p) => {
    const q = new URLSearchParams(req.query); q.set('page', p); q.set('per_page', per);
    return `<${origin(req)}${req.path}?${q}>`;
  };
  const rels = [['first', 1]];
  if (page > 1) rels.push(['prev', Math.min(page - 1, last)]);
  if (page < last) rels.push(['next', page + 1]);
  rels.push(['last', last]);
  return { 'X-Total-Count': String(total), Link: rels.map(([rel, p]) => `${link(p)}; rel="${rel}"`).join(', ') };
}

// ---------------------------------------------------------------- serializers
const iso = (s) => (s ? new Date(s.replace(' ', 'T') + 'Z').toISOString() : null);
const imageUrl = (p) => (p ? `/uploads/${p}` : null);
const publicUser = (u) => ({ id: u.id, email: u.email, name: u.name, role: u.role, created_at: iso(u.created_at) });
const productSummary = (p) => ({
  id: p.id, slug: p.slug, name: p.name,
  category: { id: p.category_id, slug: p.category_slug, name: p.category_name },
  price_cents: p.price_cents, currency: 'CAD', stock: p.stock, image: imageUrl(p.image_path), created_at: iso(p.created_at),
});
const PRODUCT_SELECT = `SELECT p.*, c.slug AS category_slug, c.name AS category_name,
  (SELECT path FROM product_images i WHERE i.product_id = p.id ORDER BY i.position, i.id LIMIT 1) AS image_path
  FROM products p JOIN categories c ON c.id = p.category_id`;
function productDetail(slug) {
  const p = db.prepare(`${PRODUCT_SELECT} WHERE p.slug = ? AND p.is_active = 1`).get(slug);
  if (!p) return null;
  const images = db.prepare('SELECT id, path, alt FROM product_images WHERE product_id = ? ORDER BY position, id').all(p.id);
  return { ...productSummary(p), description: p.description, images: images.map((i) => ({ id: i.id, url: imageUrl(i.path), alt: i.alt })) };
}
function orderJson(o) {
  const items = db.prepare(`SELECT oi.product_id, p.slug, p.name, oi.quantity, oi.unit_price_cents
    FROM order_items oi JOIN products p ON p.id = oi.product_id WHERE oi.order_id = ? ORDER BY oi.id`).all(o.id);
  return {
    id: o.id, status: o.status, items: items.map((i) => ({ ...i })),
    subtotal_cents: o.total_cents - o.shipping_cents, shipping_cents: o.shipping_cents, total_cents: o.total_cents, currency: 'CAD',
    shipping: { name: o.ship_name, line1: o.ship_line1, city: o.ship_city, postal_code: o.ship_postal_code, country: o.ship_country },
    created_at: iso(o.created_at),
  };
}

function validate(rules) {
  const details = rules.filter(([ok]) => !ok).map(([, field, message]) => ({ field, message }));
  if (details.length) throw new HttpError(422, 'validation_failed', 'Some fields are not valid', details);
}
const isStr = (v, min = 1, max = 200) => typeof v === 'string' && v.trim().length >= min && v.trim().length <= max;
const slugify = (s) => s.toLowerCase().normalize('NFKD').replace(/[̀-ͯ]/g, '').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '');

// ---------------------------------------------------------------- routes: auth
route('GET', '/api/health', (req, res) => send(res, 200, { status: 'ok' }));

route('POST', '/api/auth/register', (req, res) => {
  const { email, password, name } = req.body;
  validate([
    [typeof email === 'string' && /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email.trim()), 'email', 'must be a valid email address'],
    [typeof password === 'string' && password.length >= 8, 'password', 'must be at least 8 characters'],
    [isStr(name, 1, 80), 'name', 'is required'],
  ]);
  const normalized = email.trim().toLowerCase();
  if (db.prepare('SELECT 1 FROM users WHERE email = ?').get(normalized)) {
    throw new HttpError(409, 'email_taken', 'An account with this email already exists');
  }
  const { lastInsertRowid } = db.prepare(`INSERT INTO users (email, password_hash, name, role, created_at)
    VALUES (?, ?, ?, 'customer', datetime('now'))`).run(normalized, bcryptHash(password), name.trim());
  const user = db.prepare('SELECT * FROM users WHERE id = ?').get(lastInsertRowid);
  send(res, 201, { token: signToken(user), user: publicUser(user) });
});

route('POST', '/api/auth/login', (req, res) => {
  const { email, password } = req.body;
  if (typeof email !== 'string' || typeof password !== 'string' || !email || !password) {
    throw new HttpError(400, 'bad_request', 'email and password are required');
  }
  const user = db.prepare('SELECT * FROM users WHERE email = ? AND deleted_at IS NULL').get(email.trim().toLowerCase());
  if (!user || !bcryptVerify(password, user.password_hash)) {
    throw new HttpError(401, 'invalid_credentials', 'Email or password is incorrect');
  }
  db.prepare("UPDATE users SET last_login_at = datetime('now') WHERE id = ?").run(user.id);
  send(res, 200, { token: signToken(user), user: publicUser(user) });
});

route('GET', '/api/me', auth, (req, res) => send(res, 200, publicUser(req.user)));

// ---------------------------------------------------------------- routes: catalogue
route('GET', '/api/categories', (req, res) => {
  const rows = db.prepare(`SELECT c.id, c.slug, c.name, COUNT(p.id) AS product_count FROM categories c
    LEFT JOIN products p ON p.category_id = c.id AND p.is_active = 1 GROUP BY c.id ORDER BY c.position, c.id`).all();
  send(res, 200, rows.map((r) => ({ ...r })));
});

const SORTS = { newest: 'p.created_at DESC', name: 'p.name ASC', price: 'p.price_cents ASC', '-price': 'p.price_cents DESC' };
route('GET', '/api/products', (req, res) => {
  const pg = pagination(req);
  const sort = req.query.get('sort') || 'newest';
  if (!SORTS[sort]) throw new HttpError(400, 'invalid_sort', `sort must be one of: ${Object.keys(SORTS).join(', ')}`);
  const where = ['p.is_active = 1']; const args = [];
  if (req.query.get('category')) { where.push('c.slug = ?'); args.push(req.query.get('category')); }
  if (req.query.get('q')) { where.push('(p.name LIKE ? OR p.description LIKE ?)'); args.push(`%${req.query.get('q')}%`, `%${req.query.get('q')}%`); }
  const filter = `WHERE ${where.join(' AND ')}`;
  const { n } = db.prepare(`SELECT COUNT(*) AS n FROM products p JOIN categories c ON c.id = p.category_id ${filter}`).get(...args);
  const rows = db.prepare(`${PRODUCT_SELECT} ${filter} ORDER BY ${SORTS[sort]}, p.id ASC LIMIT ? OFFSET ?`).all(...args, pg.per, pg.offset);
  send(res, 200, rows.map(productSummary), pageHeaders(req, pg, n));
});

route('GET', '/api/products/:slug', (req, res) => {
  const p = productDetail(req.params.slug);
  if (!p) throw new HttpError(404, 'not_found', 'Product not found');
  send(res, 200, p);
});

route('POST', '/api/products', auth, requireRole('admin'), (req, res) => {
  const b = req.body;
  validate([
    [isStr(b.name, 2, 120), 'name', 'must be 2 to 120 characters'],
    [Number.isInteger(b.category_id), 'category_id', 'is required'],
    [Number.isInteger(b.price_cents) && b.price_cents > 0, 'price_cents', 'must be a positive whole number of cents'],
    [b.stock === undefined || (Number.isInteger(b.stock) && b.stock >= 0), 'stock', 'must be zero or more'],
  ]);
  if (!db.prepare('SELECT 1 FROM categories WHERE id = ?').get(b.category_id)) {
    throw new HttpError(422, 'validation_failed', 'Some fields are not valid', [{ field: 'category_id', message: 'does not exist' }]);
  }
  const slug = b.slug ? slugify(String(b.slug)) : slugify(b.name);
  try {
    db.prepare(`INSERT INTO products (category_id, slug, name, description, price_cents, stock, is_active, created_at, updated_at)
      VALUES (?, ?, ?, ?, ?, ?, 1, datetime('now'), datetime('now'))`)
      .run(b.category_id, slug, b.name.trim(), String(b.description ?? ''), b.price_cents, b.stock ?? 0);
  } catch (e) {
    if (/UNIQUE constraint failed: products\.slug/.test(e.message)) throw new HttpError(409, 'slug_taken', `A product with slug "${slug}" already exists`);
    throw e;
  }
  send(res, 201, productDetail(slug), { Location: `/api/products/${slug}` });
});

// multer replacement: one file field named "image", optional "alt" text field.
function parseMultipart(buf, contentType) {
  const m = /boundary=(?:"([^"]+)"|([^;\s]+))/i.exec(contentType || '');
  if (!m) throw new HttpError(400, 'bad_request', 'Expected multipart/form-data');
  const boundary = Buffer.from(`--${m[1] || m[2]}`);
  const parts = [];
  let pos = buf.indexOf(boundary);
  while (pos !== -1) {
    const start = pos + boundary.length;
    if (buf.subarray(start, start + 2).toString() === '--') break;
    const headEnd = buf.indexOf('\r\n\r\n', start);
    const next = buf.indexOf(boundary, headEnd);
    if (headEnd === -1 || next === -1) throw new HttpError(400, 'bad_request', 'Malformed multipart body');
    const head = buf.subarray(start + 2, headEnd).toString('utf8');
    const disp = /content-disposition:[^\r\n]*?\bname="([^"]*)"(?:;\s*filename="([^"]*)")?/i.exec(head);
    parts.push({ name: disp?.[1], filename: disp?.[2], data: buf.subarray(headEnd + 4, next - 2) });
    pos = next;
  }
  return parts;
}
function sniffImage(b) {
  if (b.length > 8 && b.readUInt32BE(0) === 0x89504e47) return '.png';
  if (b.length > 3 && b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff) return '.jpg';
  if (b.length > 12 && b.toString('latin1', 0, 4) === 'RIFF' && b.toString('latin1', 8, 12) === 'WEBP') return '.webp';
  return null;
}
route('POST', '/api/products/:id/images', auth, requireRole('admin'), (req, res) => {
  const product = db.prepare('SELECT id FROM products WHERE id = ?').get(Number(req.params.id));
  if (!product) throw new HttpError(404, 'not_found', 'Product not found');
  const parts = parseMultipart(req.rawBody, req.headers['content-type']);
  const file = parts.find((p) => p.name === 'image' && p.filename !== undefined);
  const alt = parts.find((p) => p.name === 'alt')?.data.toString('utf8') || '';
  if (!file || !file.data.length) throw new HttpError(422, 'invalid_file', 'Attach an image in the "image" field');
  const ext = sniffImage(file.data);
  if (!ext) throw new HttpError(422, 'invalid_file', 'Only PNG, JPEG and WebP images are accepted');
  const year = String(new Date().getUTCFullYear());
  const rel = `${year}/${crypto.randomBytes(8).toString('hex')}${ext}`;
  fs.mkdirSync(path.join(UPLOAD_DIR, year), { recursive: true });
  fs.writeFileSync(path.join(UPLOAD_DIR, rel), file.data);
  const { pos } = db.prepare('SELECT COALESCE(MAX(position), 0) + 1 AS pos FROM product_images WHERE product_id = ?').get(product.id);
  const { lastInsertRowid } = db.prepare(`INSERT INTO product_images (product_id, path, alt, position, created_at)
    VALUES (?, ?, ?, ?, datetime('now'))`).run(product.id, rel, alt, pos);
  send(res, 201, { id: Number(lastInsertRowid), url: imageUrl(rel), alt, position: pos });
});

// ---------------------------------------------------------------- routes: orders
route('GET', '/api/orders', auth, (req, res) => {
  const pg = pagination(req, 10);
  const { n } = db.prepare('SELECT COUNT(*) AS n FROM orders WHERE user_id = ?').get(req.user.id);
  const rows = db.prepare('SELECT * FROM orders WHERE user_id = ? ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?').all(req.user.id, pg.per, pg.offset);
  send(res, 200, rows.map(orderJson), pageHeaders(req, pg, n));
});

route('GET', '/api/orders/:id', auth, (req, res) => {
  const o = db.prepare('SELECT * FROM orders WHERE id = ?').get(Number(req.params.id));
  // Someone else's order answers 404, not 403, so order numbers cannot be probed.
  if (!o || (o.user_id !== req.user.id && req.user.role !== 'admin')) throw new HttpError(404, 'not_found', 'Order not found');
  send(res, 200, orderJson(o));
});

route('POST', '/api/orders', auth, (req, res) => {
  const { items, shipping } = req.body;
  const s = shipping || {};
  validate([
    [Array.isArray(items) && items.length > 0 && items.length <= 20, 'items', 'must list 1 to 20 products'],
    [Array.isArray(items) && items.every((i) => Number.isInteger(i?.product_id) && Number.isInteger(i?.quantity) && i.quantity >= 1 && i.quantity <= 20),
      'items', 'each item needs a product_id and a quantity from 1 to 20'],
    [isStr(s.name, 1, 100), 'shipping.name', 'is required'],
    [isStr(s.line1, 1, 200), 'shipping.line1', 'is required'],
    [isStr(s.city, 1, 100), 'shipping.city', 'is required'],
    [isStr(s.postal_code, 3, 12), 'shipping.postal_code', 'is required'],
    [s.country === 'CA', 'shipping.country', 'we only ship within Canada (CA)'],
  ]);
  // All or nothing: every stock decrement, the order and its lines commit together or not at all.
  db.exec('BEGIN IMMEDIATE');
  try {
    let subtotal = 0;
    const lines = [];
    for (const it of items) {
      const p = db.prepare('SELECT id, name, price_cents, stock FROM products WHERE id = ? AND is_active = 1').get(it.product_id);
      if (!p) throw new HttpError(422, 'validation_failed', 'Some fields are not valid', [{ field: 'items', message: `product ${it.product_id} does not exist` }]);
      const { changes } = db.prepare('UPDATE products SET stock = stock - ?, updated_at = datetime(\'now\') WHERE id = ? AND stock >= ?').run(it.quantity, p.id, it.quantity);
      if (!changes) throw new HttpError(409, 'insufficient_stock', `Only ${p.stock} left of "${p.name}"`);
      subtotal += p.price_cents * it.quantity;
      lines.push([p.id, it.quantity, p.price_cents]);
    }
    const shippingCents = subtotal >= FREE_SHIPPING_FROM ? 0 : SHIPPING_CENTS;
    const { lastInsertRowid: orderId } = db.prepare(`INSERT INTO orders
      (user_id, status, total_cents, shipping_cents, ship_name, ship_line1, ship_city, ship_postal_code, ship_country, created_at)
      VALUES (?, 'placed', ?, ?, ?, ?, ?, ?, ?, datetime('now'))`)
      .run(req.user.id, subtotal + shippingCents, shippingCents, s.name.trim(), s.line1.trim(), s.city.trim(), s.postal_code.trim().toUpperCase(), s.country);
    const addLine = db.prepare('INSERT INTO order_items (order_id, product_id, quantity, unit_price_cents) VALUES (?, ?, ?, ?)');
    for (const l of lines) addLine.run(orderId, ...l);
    db.exec('COMMIT');
    const o = db.prepare('SELECT * FROM orders WHERE id = ?').get(orderId);
    send(res, 201, orderJson(o), { Location: `/api/orders/${orderId}` });
  } catch (e) {
    db.exec('ROLLBACK');
    throw e;
  }
});

// ---------------------------------------------------------------- static files and the SPA fallback
const MIME = {
  '.html': 'text/html; charset=UTF-8', '.js': 'application/javascript; charset=UTF-8', '.css': 'text/css; charset=UTF-8',
  '.svg': 'image/svg+xml', '.png': 'image/png', '.jpg': 'image/jpeg', '.webp': 'image/webp', '.ico': 'image/x-icon',
  '.txt': 'text/plain; charset=UTF-8', '.json': 'application/json; charset=UTF-8', '.webmanifest': 'application/manifest+json',
};
function fileUnder(root, urlPath) {
  const full = path.resolve(root, '.' + decodeURIComponent(urlPath));
  if (!full.startsWith(root + path.sep)) return null;
  try { return fs.statSync(full).isFile() ? full : null; } catch { return null; }
}
function sendFile(res, file, cacheControl) {
  const data = fs.readFileSync(file);
  res.writeHead(200, { 'X-Powered-By': 'Express', 'Content-Type': MIME[path.extname(file)] || 'application/octet-stream', 'Content-Length': data.length, 'Cache-Control': cacheControl });
  res.end(res.req.method === 'HEAD' ? undefined : data);
}
function serveStatic(req, res) {
  if (req.method !== 'GET' && req.method !== 'HEAD') return send(res, 404, `Cannot ${req.method} ${req.path}`, { 'Content-Type': 'text/html; charset=utf-8' });
  if (req.path.startsWith('/uploads/')) {
    const f = fileUnder(UPLOAD_DIR, req.path.slice('/uploads'.length));
    return f ? sendFile(res, f, 'public, max-age=86400') : send(res, 404, 'Not Found', { 'Content-Type': 'text/plain; charset=utf-8' });
  }
  const f = fileUnder(STATIC_DIR, req.path);
  if (f && path.basename(f) !== 'index.html') {
    return sendFile(res, f, req.path.startsWith('/assets/') ? 'public, max-age=31536000, immutable' : 'public, max-age=0');
  }
  // Client-side routes (/products/x, /account/orders/3, ...) all get the app shell.
  sendFile(res, path.join(STATIC_DIR, 'index.html'), 'no-cache');
}

// ---------------------------------------------------------------- server
const server = http.createServer((req, res) => {
  const started = process.hrtime.bigint();
  const url = new URL(req.url, 'http://x');
  req.path = url.pathname; req.query = url.searchParams;
  res.on('finish', () => console.log(`${req.method} ${req.url} ${res.statusCode} ${Number(process.hrtime.bigint() - started) / 1e6}ms`));
  const chunks = []; let size = 0;
  req.on('data', (c) => { size += c.length; if (size <= MAX_UPLOAD + 64 * 1024) chunks.push(c); });
  req.on('end', () => {
    try {
      if (size > MAX_UPLOAD + 64 * 1024) throw new HttpError(413, 'payload_too_large', 'Request body is too large');
      req.rawBody = Buffer.concat(chunks);
      req.body = {};
      if (/^application\/json/i.test(req.headers['content-type'] || '') && req.rawBody.length) {
        try { req.body = JSON.parse(req.rawBody.toString('utf8')); } catch (e) { throw new HttpError(400, 'invalid_json', `Request body is not valid JSON: ${e.message}`); }
        if (req.body === null || typeof req.body !== 'object') req.body = {};
      }
      if (!req.path.startsWith('/api/')) return serveStatic(req, res);
      const r = routes.find((x) => (x.method === req.method || (req.method === 'HEAD' && x.method === 'GET')) && x.re.test(req.path));
      if (!r) throw new HttpError(404, 'not_found', `Cannot ${req.method} ${req.path}`);
      const m = r.re.exec(req.path);
      req.params = Object.fromEntries(r.keys.map((k, i) => [k, decodeURIComponent(m[i + 1])]));
      for (const h of r.handlers) { h(req, res); if (res.headersSent) break; }
    } catch (e) {
      if (!(e instanceof HttpError)) console.error(e);
      const err = e instanceof HttpError ? e : new HttpError(500, 'internal_error', 'Something went wrong');
      const headers = err.status === 401 && err.code !== 'invalid_credentials' ? { 'WWW-Authenticate': `Bearer error="${err.code === 'unauthorized' ? 'invalid_request' : 'invalid_token'}"` } : {};
      if (!res.headersSent) send(res, err.status, { error: { code: err.code, message: err.message, ...(err.details && { details: err.details }) } }, headers);
    }
  });
});
server.listen(PORT, () => console.log(`shop listening on :${PORT}`));
process.on('SIGTERM', () => server.close(() => { db.close(); process.exit(0); }));
