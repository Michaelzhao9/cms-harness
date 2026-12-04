// Records journey.json by driving the original back end (back/server.mjs) on a fresh copy of the database.
// Run: node tests/fixtures/existing/clinic/record.mjs
// Cookies are sent by hand in each step (a "Cookie" header built from values captured earlier), so the
// journey shows exactly which cookie each request carries.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { record } from '../journey.mjs';

const site = path.dirname(fileURLToPath(import.meta.url));
const original = {
  database: '{tmp}/clinic.sqlite3',
  env: { DJANGO_SECRET_KEY: 'test-only-django-secret-7d9a1c4e2b8f', DATABASE_URL: 'sqlite://{tmp}/clinic.sqlite3', ALLOWED_HOSTS: 'localhost,127.0.0.1,.willowbank.test', SESSION_COOKIE_SECURE: 'False' },
  ready: '/doctors/',
};
const manifest = JSON.parse(fs.readFileSync(path.join(site, 'front/static/staticfiles.json'), 'utf8')).paths;

const HTTP_DATE = '[A-Z][a-z]{2}, \\d\\d [A-Z][a-z]{2} \\d{4} \\d\\d:\\d\\d:\\d\\d GMT';
// What changes from run to run: CSRF cookie and form tokens, the session key, cookie and Expires dates.
const vol = (sid, csrf) => [
  `csrftoken={{${csrf}:[A-Za-z0-9]{32}}}`,
  `wb_sessionid={{${sid}:[a-z0-9]{32}}}`,
  `name=csrfmiddlewaretoken value={{form_token:[A-Za-z0-9]{64}}}`,
  `{{:${HTTP_DATE}}}`,
];
const PAGE = ['vary', 'cache-control', 'set-cookie'];
const SECURITY = ['x-frame-options', 'x-content-type-options', 'referrer-policy', 'cross-origin-opener-policy'];
const maya = (extra = {}) => ({ cookie: 'csrftoken=${csrf}; wb_sessionid=${sid}', ...extra });
const desk = (extra = {}) => ({ cookie: 'csrftoken=${desk_csrf}; wb_sessionid=${desk_sid}', ...extra });
const post = (path, headers, form) => ({ method: 'POST', path, headers, form });

const steps = [
  // --- public pages, static files, trailing slashes
  { name: 'home page, signed out', path: '/', keep: [...PAGE, ...SECURITY], expect: 200 },
  { name: 'hashed stylesheet from the collectstatic manifest', path: `/static/${manifest['css/site.css']}`, keep: ['cache-control'], expect: 200 },
  { name: 'hashed script', path: `/static/${manifest['js/clinic.js']}`, keep: ['cache-control'], expect: 200 },
  { name: 'the unhashed copy is served too, with a short cache', path: '/static/css/site.css', keep: ['cache-control'], expect: 200 },
  { name: 'a missing address without its trailing slash is redirected permanently', path: '/doctors', expect: 301 },
  { name: 'the redirect keeps the query string', path: '/doctors?specialty=pediatrics', expect: 301 },
  { name: 'all doctors', path: '/doctors/', keep: PAGE, expect: 200 },
  { name: 'filter by service and accepting new patients (query string)', path: '/doctors/?specialty=family-medicine&accepting=1', expect: 200 },
  { name: 'a filter that matches nobody', path: '/doctors/?specialty=womens-health&accepting=1', expect: 200 },
  { name: 'doctor page by slug', path: '/doctors/ana-ruiz/', expect: 200 },
  { name: 'unknown doctor', path: '/doctors/nobody-here/', expect: 404 },
  { name: 'unknown page', path: '/no-such-page/', expect: 404 },

  // --- signing in: login required, CSRF, wrong password, inactive account
  { name: 'appointments need a signed-in user', path: '/appointments/', expect: 302 },
  { name: 'the login redirect carries the full path, query included', path: '/appointments/new/?doctor=ana-ruiz', expect: 302 },
  { name: 'login page sets the CSRF cookie and puts a masked token in the form', path: '/accounts/login/?next=/appointments/', keep: [...PAGE, ...SECURITY], vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'a form post without the CSRF cookie is refused', ...post('/accounts/login/', {}, { csrfmiddlewaretoken: '${form_token}', username: 'maya.chen', password: 'maya-willow-10', next: '/appointments/' }), expect: 403 },
  { name: 'a form post without the token is refused', ...post('/accounts/login/', { cookie: 'csrftoken=${csrf}' }, { username: 'maya.chen', password: 'maya-willow-10', next: '/appointments/' }), expect: 403 },
  { name: 'a form post with a wrong token is refused', ...post('/accounts/login/', { cookie: 'csrftoken=${csrf}' }, { csrfmiddlewaretoken: 'Z'.repeat(64), username: 'maya.chen', password: 'maya-willow-10' }), expect: 403 },
  { name: 'a form post from another origin is refused', ...post('/accounts/login/', { cookie: 'csrftoken=${csrf}', origin: 'http://evil.example' }, { csrfmiddlewaretoken: '${form_token}', username: 'maya.chen', password: 'maya-willow-10' }), expect: 403 },
  { name: 'wrong password: the form again, with an error', ...post('/accounts/login/', { cookie: 'csrftoken=${csrf}' }, { csrfmiddlewaretoken: '${form_token}', username: 'maya.chen', password: 'wrong-password', next: '/appointments/' }), keep: PAGE, vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'usernames are case-sensitive', ...post('/accounts/login/', { cookie: 'csrftoken=${csrf}' }, { csrfmiddlewaretoken: '${form_token}', username: 'Maya.Chen', password: 'maya-willow-10', next: '/appointments/' }), vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'an inactive account cannot sign in', ...post('/accounts/login/', { cookie: 'csrftoken=${csrf}' }, { csrfmiddlewaretoken: '${form_token}', username: 'old.patient', password: 'former-willow-00', next: '/appointments/' }), vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'patient signs in (an old 260000-iteration hash, upgraded on the way): new session, rotated CSRF cookie', ...post('/accounts/login/', { cookie: 'csrftoken=${csrf}' }, { csrfmiddlewaretoken: '${form_token}', username: 'maya.chen', password: 'maya-willow-10', next: '/appointments/' }), keep: PAGE, vol: vol('sid', 'csrf'), expect: 302 },

  // --- a patient's view
  { name: 'my appointments, times in the clinic time zone', path: '/appointments/', headers: maya(), keep: PAGE, vol: vol('sid', 'csrf'), expect: 200 },
  { name: "another patient's appointment does not exist for me", path: '/appointments/61/', headers: maya(), vol: vol('sid', 'csrf'), expect: 404 },
  { name: 'staff pages are forbidden to patients', path: '/staff/patients/', headers: maya(), vol: vol('sid', 'csrf'), expect: 403 },
  { name: 'patients cannot check anyone in (JSON answer)', method: 'POST', path: '/appointments/82/check-in/', headers: maya({ 'x-csrftoken': '${csrf}', 'x-requested-with': 'XMLHttpRequest' }), expect: 403 },
  { name: 'booking form with the doctor chosen from the query string', path: '/appointments/new/?doctor=ana-ruiz', headers: maya(), vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'booking in the past without a reason', ...post('/appointments/new/', maya(), { csrfmiddlewaretoken: '${form_token}', doctor: 'ana-ruiz', date: '2020-01-06', time: '09:30', reason: '' }), vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'booking on a Saturday', ...post('/appointments/new/', maya(), { csrfmiddlewaretoken: '${form_token}', doctor: 'ana-ruiz', date: '2036-03-15', time: '10:30', reason: 'Annual physical' }), vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'booking a date that does not exist, at a time not offered, with no doctor', ...post('/appointments/new/', maya(), { csrfmiddlewaretoken: '${form_token}', doctor: '', date: '2036-02-30', time: '08:00', reason: 'Annual physical' }), vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'book an appointment (local time 10:30, daylight time)', ...post('/appointments/new/', maya(), { csrfmiddlewaretoken: '${form_token}', doctor: 'ana-ruiz', date: '2036-03-12', time: '10:30', reason: 'Annual physical\nAlso: renew allergy prescription' }), vol: [...vol('sid', 'csrf'), '/appointments/{{appt:\\d+}}/'], keep: PAGE, expect: 302 },
  { name: 'the new appointment shows the one-time message', path: '/appointments/${appt}/', headers: maya(), keep: PAGE, vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'the message is gone on the next visit', path: '/appointments/${appt}/', headers: maya(), vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'the same slot cannot be booked twice', path: '/appointments/new/', headers: maya(), vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'the same slot cannot be booked twice (post)', ...post('/appointments/new/', maya(), { csrfmiddlewaretoken: '${form_token}', doctor: 'ana-ruiz', date: '2036-03-12', time: '10:30', reason: 'Second try' }), vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'cancel: the confirmation page', path: '/appointments/${appt}/cancel/', headers: maya(), vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'cancel: confirm', ...post('/appointments/${appt}/cancel/', maya(), { csrfmiddlewaretoken: '${form_token}' }), expect: 302 },
  { name: 'cancelled', path: '/appointments/${appt}/', headers: maya(), vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'cancelling twice only warns', ...post('/appointments/${appt}/cancel/', maya(), { csrfmiddlewaretoken: '${form_token}' }), vol: vol('sid', 'csrf'), expect: 302 },
  { name: 'the warning', path: '/appointments/${appt}/', headers: maya(), vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'log out needs POST', path: '/accounts/logout/', headers: maya(), keep: ['allow'], expect: 405 },
  { name: 'log out', ...post('/accounts/logout/', maya(), { csrfmiddlewaretoken: '${form_token}' }), keep: PAGE, vol: vol('old_sid', 'csrf'), expect: 302 },
  { name: 'the old session cookie no longer signs anyone in', path: '/appointments/', headers: maya(), expect: 302 },
  { name: 'login page again', path: '/accounts/login/', headers: { cookie: 'csrftoken=${csrf}' }, vol: vol('sid', 'csrf'), expect: 200 },
  { name: 'the upgraded password hash still signs in', ...post('/accounts/login/', { cookie: 'csrftoken=${csrf}' }, { csrfmiddlewaretoken: '${form_token}', username: 'maya.chen', password: 'maya-willow-10', next: '' }), keep: PAGE, vol: vol('sid', 'csrf'), expect: 302 },

  // --- the front desk: another browser
  { name: 'front desk: login page', path: '/accounts/login/', vol: vol('desk_sid', 'desk_csrf'), expect: 200 },
  { name: 'front desk signs in', ...post('/accounts/login/', { cookie: 'csrftoken=${desk_csrf}' }, { csrfmiddlewaretoken: '${form_token}', username: 'jkowalski', password: 'frontdesk-larch-7', next: '/appointments/?date=2026-12-10' }), keep: PAGE, vol: vol('desk_sid', 'desk_csrf'), expect: 302 },
  { name: "a day's list in local time: the 7:30 p.m. visit is stored on the next UTC day", path: '/appointments/?date=2026-12-10', headers: desk(), keep: PAGE, vol: vol('desk_sid', 'desk_csrf'), expect: 200 },
  { name: 'one doctor that day', path: '/appointments/?date=2026-12-10&doctor=ana-ruiz', headers: desk(), vol: vol('desk_sid', 'desk_csrf'), expect: 200 },
  { name: 'the next day does not show it', path: '/appointments/?date=2026-12-11', headers: desk(), vol: vol('desk_sid', 'desk_csrf'), expect: 200 },
  { name: 'patient search', path: '/staff/patients/?q=chen', headers: desk(), vol: vol('desk_sid', 'desk_csrf'), expect: 200 },
  { name: 'check in without the X-CSRFToken header is refused', method: 'POST', path: '/appointments/82/check-in/', headers: desk({ 'x-requested-with': 'XMLHttpRequest' }), expect: 403 },
  { name: 'check in (token from the cookie, in the header, as clinic.js sends it)', method: 'POST', path: '/appointments/82/check-in/', headers: desk({ 'x-csrftoken': '${desk_csrf}', 'x-requested-with': 'XMLHttpRequest' }), expect: 200 },
  { name: 'checking in twice', method: 'POST', path: '/appointments/82/check-in/', headers: desk({ 'x-csrftoken': '${desk_csrf}', 'x-requested-with': 'XMLHttpRequest' }), expect: 409 },
  { name: 'staff see any appointment, with the patient', path: '/appointments/82/', headers: desk(), vol: vol('desk_sid', 'desk_csrf'), expect: 200 },
  { name: 'staff cannot use the patient booking form', path: '/appointments/new/', headers: desk(), vol: vol('desk_sid', 'desk_csrf'), expect: 403 },
  { name: 'a missing static file', path: '/static/css/missing.css', expect: 404 },
];
// Once booked, the new appointment's id is a value of this run wherever it appears.
const booked = steps.findIndex((s) => s.name.startsWith('book an appointment'));
steps.forEach((s, i) => { s.vol ??= vol('sid', 'csrf'); if (i > booked) s.vol = [...s.vol, '/appointments/${appt}/']; });
await record(site, original, steps);
