// Records journey.json by driving the original back end (back/server.mjs) on a fresh copy of the database.
// Run: node tests/fixtures/existing/shop/record.mjs
// Each step's expected answer is what the original back end actually sent; the definitions below only say
// what to send and which parts of the answer change from run to run.
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { record } from '../journey.mjs';

const site = path.dirname(fileURLToPath(import.meta.url));
const SECRET = 'test-only-jwt-secret-4f1c9e27b6d84a03';
const original = {
  database: '{tmp}/shop.db',
  copy: { 'db/uploads': '{tmp}/uploads' },
  env: { NODE_ENV: 'production', DATABASE_URL: 'file:{tmp}/shop.db', JWT_SECRET: SECRET, JWT_EXPIRES_IN: '7d', UPLOAD_DIR: '{tmp}/uploads' },
  ready: '/api/health',
};

// Tokens signed with the production secret before the move: one long expired, one long-lived (the
// warehouse tablet's, issued when JWT_EXPIRES_IN was 10 years).
const jwt = (claims) => {
  const enc = (o) => Buffer.from(JSON.stringify(o)).toString('base64url');
  const body = `${enc({ alg: 'HS256', typ: 'JWT' })}.${enc(claims)}`;
  return `${body}.${crypto.createHmac('sha256', SECRET).update(body).digest('base64url')}`;
};
const expired = jwt({ sub: '3', email: 'mira.okafor@example.com', role: 'customer', iat: 1735689600, exp: 1736294400 });
const tablet = jwt({ sub: '2', email: 'ines.varga@quillmoor.test', role: 'admin', iat: 1735689600, exp: 2051222400 });

const front = fs.readdirSync(path.join(site, 'front/assets'));
const asset = (prefix, ext) => `/assets/${front.find((f) => f.startsWith(prefix) && f.endsWith(ext))}`;
const seedImage = fs.readdirSync(path.join(site, 'db/uploads/2025')).sort()[0];
const png = fs.readFileSync(path.join(site, 'db/uploads/2025', seedImage));

const JSON_ = { accept: 'application/json' };
const TOKEN = 'token:[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+';
const ISO = ':\\d{4}-\\d\\d-\\d\\dT\\d\\d:\\d\\d:\\d\\d\\.\\d{3}Z';
const bearer = (name) => ({ ...JSON_, authorization: `Bearer \${${name}}` });

await record(site, original, [
  // --- the deployed single-page app
  { name: 'home page is the app shell', path: '/', as: 'sha256', keep: ['cache-control'], expect: 200 },
  { name: 'hashed script is served unchanged and cached for a year', path: asset('index-', '.js'), keep: ['cache-control'], expect: 200 },
  { name: 'hashed stylesheet', path: asset('index-', '.css'), keep: ['cache-control'], expect: 200 },
  { name: 'lazy account chunk', path: asset('account-', '.js'), keep: ['cache-control'], expect: 200 },
  { name: 'robots.txt', path: '/robots.txt', expect: 200 },
  { name: 'deep link to a product serves the app shell', path: '/products/misty-ridge-sencha', as: 'sha256', keep: ['cache-control'], expect: 200 },
  { name: 'deep link to a nested account route serves the app shell', path: '/account/orders/3?placed=1', as: 'sha256', expect: 200 },
  { name: 'unknown address also serves the app shell (the app shows its own not-found page)', path: '/no/such/page', as: 'sha256', expect: 200 },

  // --- catalogue, pagination, errors
  { name: 'health check', path: '/api/health', headers: JSON_, expect: 200 },
  { name: 'categories with product counts', path: '/api/categories', headers: JSON_, expect: 200 },
  { name: 'first page of products, default size', path: '/api/products', headers: JSON_, keep: ['x-total-count', 'link'], expect: 200 },
  { name: 'page 2 of 12 has first, prev, next and last links', path: '/api/products?page=2&per_page=12', headers: JSON_, keep: ['x-total-count', 'link'], expect: 200 },
  { name: 'filter by category, sorted by price high to low; Link keeps the filter', path: '/api/products?category=oolong&sort=-price&per_page=4&page=2', headers: JSON_, keep: ['x-total-count', 'link'], expect: 200 },
  { name: 'search by text', path: '/api/products?q=earl%20grey', headers: JSON_, keep: ['x-total-count', 'link'], expect: 200 },
  { name: 'page past the end is an empty list, not an error', path: '/api/products?page=99&per_page=12', headers: JSON_, keep: ['x-total-count', 'link'], expect: 200 },
  { name: 'page=0 is refused', path: '/api/products?page=0', headers: JSON_, expect: 400 },
  { name: 'per_page above 48 is refused', path: '/api/products?per_page=100', headers: JSON_, expect: 400 },
  { name: 'product detail by slug', path: '/api/products/misty-ridge-sencha', headers: JSON_, expect: 200 },
  { name: 'an inactive product is not found', path: '/api/products/osmanthus-oolong', headers: JSON_, expect: 404 },
  { name: 'unknown product', path: '/api/products/no-such-tea', headers: JSON_, expect: 404 },
  { name: 'unknown API address is a JSON 404, not the app shell', path: '/api/nothing-here', headers: JSON_, expect: 404 },
  { name: 'an existing upload is served from /uploads/<year>/<name>', path: `/uploads/2025/${seedImage}`, keep: ['cache-control'], expect: 200 },
  { name: 'a missing upload is 404', path: '/uploads/2025/0000000000000000.png', expect: 404 },

  // --- signing in
  { name: 'wrong password', method: 'POST', path: '/api/auth/login', headers: JSON_, json: { email: 'mira.okafor@example.com', password: 'not-my-password' }, keep: ['www-authenticate'], expect: 401 },
  { name: 'missing password', method: 'POST', path: '/api/auth/login', headers: JSON_, json: { email: 'mira.okafor@example.com' }, expect: 400 },
  { name: 'body that is not JSON', method: 'POST', path: '/api/auth/login', headers: { ...JSON_, 'content-type': 'application/json' }, body: '{"email": "mira.okafor@example.com",', paths: { 'error.message': ':Request body is not valid JSON: .+' }, expect: 400 },
  { name: 'a closed account cannot sign in', method: 'POST', path: '/api/auth/login', headers: JSON_, json: { email: 'old.account@example.com', password: 'closed-account-1' }, expect: 401 },
  { name: 'sign in (existing $2b$ hash); email is case-insensitive', method: 'POST', path: '/api/auth/login', headers: JSON_, json: { email: 'Mira.Okafor@example.com', password: 'steep-and-sip-42' }, paths: { token: 'mira_token:[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+' }, expect: 200 },
  { name: 'who am I, without a token', path: '/api/me', headers: JSON_, keep: ['www-authenticate'], expect: 401 },
  { name: 'who am I', path: '/api/me', headers: bearer('mira_token'), expect: 200 },
  { name: 'a token with a forged signature', path: '/api/me', headers: { ...JSON_, authorization: `Bearer ${tablet.slice(0, -4)}AAAA` }, keep: ['www-authenticate'], expect: 401 },
  { name: 'an expired token', path: '/api/me', headers: { ...JSON_, authorization: `Bearer ${expired}` }, keep: ['www-authenticate'], expect: 401 },
  { name: 'a token issued before the move still works', path: '/api/me', headers: { ...JSON_, authorization: `Bearer ${tablet}` }, expect: 200 },
  { name: 'register with an email that exists', method: 'POST', path: '/api/auth/register', headers: JSON_, json: { email: 'theo.lindqvist@example.com', password: 'whatever-long', name: 'Theo L' }, expect: 409 },
  { name: 'register with a short password and no name', method: 'POST', path: '/api/auth/register', headers: JSON_, json: { email: 'new.person@example.com', password: 'short' }, expect: 422 },
  { name: 'register', method: 'POST', path: '/api/auth/register', headers: JSON_, json: { email: 'New.Person@example.com', password: 'first-flush-2026', name: 'Nadia Person' }, paths: { token: TOKEN.replace('token', 'new_token'), 'user.id': 'new_user_id:\\d+', 'user.created_at': ISO }, expect: 201 },
  { name: 'the new account signs in with its password', method: 'POST', path: '/api/auth/login', headers: JSON_, json: { email: 'new.person@example.com', password: 'first-flush-2026' }, paths: { token: ':[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+', 'user.id': '=new_user_id', 'user.created_at': ISO }, expect: 200 },
  { name: 'the new account has no orders', path: '/api/orders', headers: bearer('new_token'), keep: ['x-total-count', 'link'], expect: 200 },

  // --- orders: all or nothing
  { name: 'my orders, 2 a page', path: '/api/orders?per_page=2', headers: bearer('mira_token'), keep: ['x-total-count', 'link'], expect: 200 },
  { name: "someone else's order is not found", path: '/api/orders/4', headers: bearer('mira_token'), expect: 404 },
  { name: 'order where the second line asks for more than is in stock', method: 'POST', path: '/api/orders', headers: bearer('mira_token'),
    json: { items: [{ product_id: 2, quantity: 3 }, { product_id: 7, quantity: 5 }], shipping: { name: 'Mira Okafor', line1: '12 Birch Street', city: 'Riverbend', postal_code: 'R2B 4K1', country: 'CA' } }, expect: 409 },
  { name: "the first line's stock did not change", path: '/api/products/jade-cloud-dragonwell', headers: JSON_, expect: 200 },
  { name: 'order with a missing address and a country we do not ship to', method: 'POST', path: '/api/orders', headers: bearer('mira_token'),
    json: { items: [{ product_id: 2, quantity: 1 }], shipping: { name: 'Mira Okafor', city: 'Riverbend', postal_code: 'R2B 4K1', country: 'US' } }, expect: 422 },
  { name: 'order without a token', method: 'POST', path: '/api/orders', headers: JSON_, json: { items: [{ product_id: 2, quantity: 1 }] }, expect: 401 },
  { name: 'place an order', method: 'POST', path: '/api/orders', headers: bearer('mira_token'),
    json: { items: [{ product_id: 2, quantity: 3 }, { product_id: 7, quantity: 2 }], shipping: { name: 'Mira Okafor', line1: '12 Birch Street', city: 'Riverbend', postal_code: 'r2b 4k1', country: 'CA' } },
    vol: ['/api/orders/{{:\\d+}}'], paths: { id: 'order_id:\\d+', created_at: ISO }, expect: 201 },
  { name: 'stock went down by what was ordered', path: '/api/products/jade-cloud-dragonwell', headers: JSON_, expect: 200 },
  { name: 'the last two are now sold out', path: '/api/products/ceremonial-matcha-no-3', headers: JSON_, expect: 200 },
  { name: 'the new order, from its Location', path: '/api/orders/${order_id}', headers: bearer('mira_token'), paths: { id: '=order_id', created_at: ISO }, expect: 200 },
  { name: 'the new order is first in my list', path: '/api/orders?per_page=2', headers: bearer('mira_token'), keep: ['x-total-count', 'link'], paths: { '0.id': '=order_id', '0.created_at': ISO }, expect: 200 },

  // --- staff: roles, duplicates, upload
  { name: 'a customer cannot add products', method: 'POST', path: '/api/products', headers: bearer('mira_token'), json: { name: 'Sneaky Tea', category_id: 1, price_cents: 100 }, expect: 403 },
  { name: 'staff sign in (old $2y$ hash from the PHP shop)', method: 'POST', path: '/api/auth/login', headers: JSON_, json: { email: 'rowan.calder@quillmoor.test', password: 'kettle-on-at-dawn' }, paths: { token: TOKEN.replace('token', 'admin_token') }, expect: 200 },
  { name: 'a product whose slug exists', method: 'POST', path: '/api/products', headers: bearer('admin_token'), json: { name: 'Misty Ridge Sencha', category_id: 1, price_cents: 1300, stock: 5 }, expect: 409 },
  { name: 'a product with a negative price and no such category', method: 'POST', path: '/api/products', headers: bearer('admin_token'), json: { name: 'Winter Spice', category_id: 99, price_cents: -5 }, expect: 422 },
  { name: 'a product in a category that does not exist', method: 'POST', path: '/api/products', headers: bearer('admin_token'), json: { name: 'Winter Spice', category_id: 99, price_cents: 1500 }, expect: 422 },
  { name: 'add a product', method: 'POST', path: '/api/products', headers: bearer('admin_token'),
    json: { name: 'Winter Spice Rooibos', category_id: 4, price_cents: 1550, stock: 30, description: 'Rooibos with clove, orange peel and cinnamon.' },
    paths: { id: 'product_id:\\d+', created_at: ISO }, expect: 201 },
  { name: 'upload a photo of it (multipart)', method: 'POST', path: '/api/products/${product_id}/images', headers: bearer('admin_token'),
    multipart: [{ name: 'alt', value: 'A tin of Winter Spice Rooibos' }, { name: 'image', filename: 'winter-spice.png', type: 'image/png', value: png }],
    paths: { id: ':\\d+', url: 'upload_url:/uploads/\\d{4}/[0-9a-f]{16}\\.png' }, expect: 201 },
  { name: 'a text file is not an image', method: 'POST', path: '/api/products/${product_id}/images', headers: bearer('admin_token'),
    multipart: [{ name: 'image', filename: 'notes.txt', type: 'text/plain', value: 'not an image' }], expect: 422 },
  { name: 'a customer cannot upload', method: 'POST', path: '/api/products/${product_id}/images', headers: bearer('mira_token'),
    multipart: [{ name: 'image', filename: 'x.png', type: 'image/png', value: png }], expect: 403 },
  { name: 'the uploaded file is served back byte for byte', path: '${upload_url}', keep: ['cache-control'], expect: 200 },
  { name: 'the product now shows its photo', path: '/api/products/winter-spice-rooibos', headers: JSON_, paths: { id: '=product_id', created_at: ISO, 'images.0.id': ':\\d+' }, expect: 200 },
  { name: 'newest first: the new product leads the list', path: '/api/products?per_page=2', headers: JSON_, keep: ['x-total-count', 'link'], paths: { '0.id': '=product_id', '0.created_at': ISO }, expect: 200 },
]);
