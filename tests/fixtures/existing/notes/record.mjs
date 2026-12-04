// Records journey.json by driving the original back end (back/server.mjs) on a fresh copy of the database.
// Run: node tests/fixtures/existing/notes/record.mjs
// ETags are opaque: each is captured when first seen and sent back from the variable, never spelled out.
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { record } from '../journey.mjs';

const site = path.dirname(fileURLToPath(import.meta.url));
const original = {
  database: '{tmp}/notes.db',
  env: {
    NOTES_DB: '{tmp}/notes.db', GENERATED_DIR: '{tmp}/public', SITE_URL: 'https://notes.kelpwick.example',
    CORS_ORIGINS: 'https://kelpwick.example,https://www.kelpwick.example', CRON_TOKEN: 'test-only-cron-token-51e0b7a2c9d4',
  },
  ready: '/api/tags',
};

// Test API keys from db/seed.sql (only their sha256 is stored there).
const PETRA = 'kwk_w_8f3a61c0d94e4b27a5c1e07b';     // write
const OFFICE = 'kwk_w_2b7e90d4c1f84a6e9d3058aa';    // write
const WEBSITE = 'kwk_r_5c19e8f7a2d04b63b8e4f1d0';   // read only
const REVOKED = 'kwk_w_0d4c7a9e3f1b4e58a2c6b913';   // revoked in 2025
const CRON = 'Bearer test-only-cron-token-51e0b7a2c9d4';

const TS = '\\d{4}-\\d\\d-\\d\\dT\\d\\d:\\d\\d:\\d\\dZ';
const etag = (name) => `{{${name}:"[!#-~]+"}}`;
const J = { accept: 'application/json' };
const CLUB = 'https://kelpwick.example';
const CORS = ['vary', 'access-control-allow-origin', 'access-control-expose-headers'];
const PREFLIGHT = [...CORS, 'access-control-allow-methods', 'access-control-allow-headers', 'access-control-max-age'];
const put = (slug, headers, json) => ({ method: 'PUT', path: `/api/notes/${slug}`, headers: { ...J, ...headers }, json });

const rigging = {
  title: 'Rigging checklist before every sail',
  body: 'Walk the boat bow to stern before casting off.\n- Shrouds and stays: pins in, rings taped, no broken strands.\n- Halyards free and not wrapped round the mast.\n- Sheets led correctly, stopper knots tied.\n- Furler turns freely; the furling line is not chafed.\n- Boom vang and topping lift attached.\n- Lazy jacks clear of the battens before hoisting.\nAnything doubtful: do not sail, write it on the defects board and tell the skipper.',
  tags: ['rigging', 'safety'],
};
const pontoon = {
  title: 'Pontoon C electrics',
  body: 'The pillars on pontoon C are off from December to March while the cables are replaced.\nBoats on C charge their batteries on the charging bench instead.',
  tags: ['electrical', 'dock', 'Winter'],
};

const steps = [
  // --- the static site, as nginx serves it
  { name: 'home page (try_files finds /index.html)', path: '/', expect: 200 },
  { name: 'stylesheet, cached for a week', path: '/css/site.css', keep: ['cache-control'], expect: 200 },
  { name: 'the one script every page loads', path: '/js/notes.js', keep: ['cache-control'], expect: 200 },
  { name: 'the widget other sites embed', path: '/js/embed.js', expect: 200 },
  { name: 'a note address is rewritten to note.html', path: '/notes/rigging-checklist', expect: 200 },
  { name: 'clean address: /about serves about.html', path: '/about', expect: 200 },
  { name: 'the .html address works too', path: '/search.html', expect: 200 },
  { name: 'robots.txt', path: '/robots.txt', expect: 200 },
  { name: 'unknown page: the site\'s own 404 page with status 404', path: '/no-such-page', expect: 404 },
  { name: 'a note slug with characters the rewrite does not take is not found', path: '/notes/Rigging_Checklist', expect: 404 },
  { name: 'static pages take GET only', method: 'POST', path: '/about', body: 'x=1', headers: { 'content-type': 'application/x-www-form-urlencoded' }, expect: 405 },

  // --- the redirect table for old addresses
  { name: 'old wiki page', path: '/wiki/Rigging_Checklist', expect: 301 },
  { name: 'old wiki front page', path: '/wiki/Main_Page', expect: 301 },
  { name: 'old blog post (regular expression with a named capture)', path: '/blog/2022/11/winter-haul-out/', expect: 301 },
  { name: 'old static note page', path: '/notes/galley-rota.html', expect: 301 },
  { name: 'trailing slash on a note', path: '/notes/galley-rota/', expect: 301 },
  { name: 'old feed address', path: '/rss.xml', expect: 301 },
  { name: 'an old address not in the table is simply not found', path: '/wiki/Racing', expect: 404 },

  // --- reading the API (no key needed)
  { name: 'newest notes, first page, with a cursor', path: '/api/notes', headers: J, keep: ['vary'], paths: { next: 'cursor:[A-Za-z0-9_-]+' }, expect: 200 },
  { name: 'next page from the cursor', path: '/api/notes?limit=5&after=${cursor}', headers: J, paths: { next: 'cursor2:[A-Za-z0-9_-]+' }, expect: 200 },
  { name: 'notes with a tag', path: '/api/notes?tag=safety&limit=50', headers: J, expect: 200 },
  { name: 'limit out of range', path: '/api/notes?limit=500', headers: J, expect: 400 },
  { name: 'a cursor this API never gave', path: '/api/notes?after=not-a-cursor', headers: J, expect: 400 },
  { name: 'one note, with a strong ETag', path: '/api/notes/rigging-checklist', headers: J, keep: ['etag', 'cache-control'], vol: [etag('rig1')], expect: 200 },
  { name: 'If-None-Match with that ETag: 304, no body', path: '/api/notes/rigging-checklist', headers: { ...J, 'if-none-match': '${rig1}' }, keep: ['etag', 'cache-control'], expect: 304 },
  { name: 'If-None-Match with a list that holds it: 304', path: '/api/notes/rigging-checklist', headers: { ...J, 'if-none-match': '"0000000000000000", ${rig1}' }, keep: ['etag'], expect: 304 },
  { name: 'If-None-Match with another ETag: the note', path: '/api/notes/rigging-checklist', headers: { ...J, 'if-none-match': '"0000000000000000"' }, keep: ['etag'], expect: 200 },
  { name: 'unknown note', path: '/api/notes/no-such-note', headers: J, expect: 404 },
  { name: 'a deleted note is gone (410), not unknown', path: '/api/notes/old-mooring-fees', headers: J, expect: 410 },
  { name: 'revision history', path: '/api/notes/rigging-checklist/revisions', headers: J, expect: 200 },
  { name: 'tags with note counts', path: '/api/tags', headers: J, expect: 200 },
  { name: 'full-text search: every word must match, newest first, marked snippets', path: '/api/search?q=bilge%20pump', headers: J, expect: 200 },
  { name: 'search stems words and takes the last one as a prefix', path: '/api/search?q=moor', headers: J, expect: 200 },
  { name: 'search with no matches', path: '/api/search?q=kraken', headers: J, expect: 200 },
  { name: 'search without a query', path: '/api/search?q=', headers: J, expect: 400 },

  // --- CORS for the club website on another origin
  { name: 'preflight from the club website', method: 'OPTIONS', path: '/api/notes/rigging-checklist', headers: { origin: CLUB, 'access-control-request-method': 'PUT', 'access-control-request-headers': 'content-type,if-match,x-api-key' }, keep: PREFLIGHT, expect: 204 },
  { name: 'preflight from an origin not on the list gets no CORS headers', method: 'OPTIONS', path: '/api/notes/rigging-checklist', headers: { origin: 'https://elsewhere.example', 'access-control-request-method': 'PUT' }, keep: PREFLIGHT, expect: 204 },
  { name: 'the club website widget reads the latest notes across origins', path: '/api/notes?limit=3', headers: { ...J, origin: 'https://www.kelpwick.example' }, keep: CORS, expect: 200 },
  { name: 'a read from another origin is answered without CORS headers', path: '/api/notes?limit=1', headers: { ...J, origin: 'https://elsewhere.example' }, keep: CORS, expect: 200 },

  // --- two pages listening for changes
  { name: 'a note page opens the event stream', stream: 'open', as: 'page', path: '/api/events', headers: { accept: 'text/event-stream' }, keep: ['cache-control'], expect: 200 },
  { name: 'the club website opens it across origins', stream: 'open', as: 'club', path: '/api/events', headers: { accept: 'text/event-stream', origin: CLUB }, keep: ['cache-control', ...CORS], expect: 200 },

  // --- writing: API key in X-Api-Key, If-Match required
  { name: 'save without an API key', ...put('rigging-checklist', { 'if-match': '${rig1}' }, rigging), expect: 401 },
  { name: 'save with a read-only key', ...put('rigging-checklist', { 'x-api-key': WEBSITE, 'if-match': '${rig1}' }, rigging), expect: 403 },
  { name: 'save with a revoked key', ...put('rigging-checklist', { 'x-api-key': REVOKED, 'if-match': '${rig1}' }, rigging), expect: 401 },
  { name: 'save without If-Match: 428', ...put('rigging-checklist', { 'x-api-key': PETRA }, rigging), expect: 428 },
  { name: 'save against an ETag the note never had: 412 with the current ETag', ...put('rigging-checklist', { 'x-api-key': PETRA, 'if-match': '"0000000000000000"' }, rigging), keep: ['etag'], expect: 412 },
  { name: 'save with the current ETag: new revision, new ETag', ...put('rigging-checklist', { 'x-api-key': PETRA, 'if-match': '${rig1}' }, rigging), keep: ['etag'], vol: [etag('rig2')], paths: { updated_at: `rig_at:${TS}` }, expect: 200 },
  { name: 'the note page hears about it', stream: 'next', from: 'page', paths: { id: 'ev1:\\d+', 'data.updated_at': '=rig_at' } },
  { name: 'so does the club website', stream: 'next', from: 'club', paths: { id: '=ev1', 'data.updated_at': '=rig_at' } },
  { name: 'a second editor saves from the old copy: refused with 412 (no lost update)', ...put('rigging-checklist', { 'x-api-key': OFFICE, 'if-match': '${rig1}' }, { ...rigging, body: 'Check the rig.' }), keep: ['etag'], expect: 412 },
  { name: 'the old ETag no longer gets a 304', path: '/api/notes/rigging-checklist', headers: { ...J, 'if-none-match': '${rig1}' }, keep: ['etag'], expect: 200 },
  { name: 'the new ETag does', path: '/api/notes/rigging-checklist', headers: { ...J, 'if-none-match': '${rig2}' }, keep: ['etag'], expect: 304 },
  { name: 'history now holds the replaced revision', path: '/api/notes/rigging-checklist/revisions', headers: J, expect: 200 },

  // --- creating
  { name: 'create a note; the slug comes from the title, a new tag is added', method: 'POST', path: '/api/notes', headers: { ...J, 'x-api-key': OFFICE }, json: pontoon, keep: ['etag'], vol: [etag('pc1')], paths: { created_at: `pc_at:${TS}`, updated_at: '=pc_at' }, expect: 201 },
  { name: 'the note page hears of the new note', stream: 'next', from: 'page', paths: { id: 'ev2:\\d+', 'data.updated_at': '=pc_at' } },
  { name: 'the club website too', stream: 'next', from: 'club', paths: { id: '=ev2', 'data.updated_at': '=pc_at' } },
  { name: 'the same slug again: 409', method: 'POST', path: '/api/notes', headers: { ...J, 'x-api-key': OFFICE }, json: pontoon, expect: 409 },
  { name: 'no title: 422', method: 'POST', path: '/api/notes', headers: { ...J, 'x-api-key': OFFICE }, json: { title: ' ', body: 'x' }, expect: 422 },
  { name: 'a bad slug: 422', method: 'POST', path: '/api/notes', headers: { ...J, 'x-api-key': OFFICE }, json: { title: 'Bad', slug: 'Bad Slug', body: 'x' }, expect: 422 },
  { name: 'not JSON: 415', method: 'POST', path: '/api/notes', headers: { ...J, 'x-api-key': OFFICE, 'content-type': 'text/plain' }, body: 'hello', expect: 415 },
  { name: 'broken JSON: 400', method: 'POST', path: '/api/notes', headers: { ...J, 'x-api-key': OFFICE, 'content-type': 'application/json' }, body: '{"title":', expect: 400 },
  { name: 'a read-only key cannot create', method: 'POST', path: '/api/notes', headers: { ...J, 'x-api-key': WEBSITE }, json: { title: 'Nope', body: 'x' }, expect: 403 },
  { name: 'the note page is closed', stream: 'close', from: 'page' },

  // --- more changes while that page is closed, then it comes back
  { pause: 1100 },   // so the two saves get different timestamps in the recording
  { name: 'office loads the galley rota', path: '/api/notes/galley-rota', headers: J, keep: ['etag'], vol: [etag('gal1')], expect: 200 },
  { name: 'office saves it', ...put('galley-rota', { 'x-api-key': OFFICE, 'if-match': '${gal1}' }, { title: 'Galley rota', body: 'The clubhouse galley runs on a rota posted on the fridge.\n- Monday and Thursday: racing crews cook.\n- Saturday: the yard team.\n- Sunday: closed in December.\nClean as you go; the last person out empties the bins and turns off the urn.' }), keep: ['etag'], vol: [etag('gal2')], paths: { updated_at: `gal_at:${TS}` }, expect: 200 },
  { name: 'the club website hears it', stream: 'next', from: 'club', paths: { id: 'ev3:\\d+', 'data.updated_at': '=gal_at' } },
  { name: 'delete with a stale If-Match: 412', method: 'DELETE', path: '/api/notes/pontoon-c-electrics', headers: { ...J, 'x-api-key': OFFICE, 'if-match': '"0000000000000000"' }, keep: ['etag'], expect: 412 },
  { name: 'delete the new note', method: 'DELETE', path: '/api/notes/pontoon-c-electrics', headers: { ...J, 'x-api-key': OFFICE, 'if-match': '${pc1}' }, expect: 204 },
  { name: 'the club website hears it', stream: 'next', from: 'club', paths: { id: 'ev4:\\d+' } },
  { name: 'club website closes', stream: 'close', from: 'club' },
  { name: 'the note page reconnects with Last-Event-ID', stream: 'open', as: 'late', path: '/api/events', headers: { accept: 'text/event-stream', 'last-event-id': '${ev2}' }, expect: 200 },
  { name: 'it gets the change it missed', stream: 'next', from: 'late', paths: { id: '=ev3', 'data.updated_at': '=gal_at' } },
  { name: 'and the delete it missed', stream: 'next', from: 'late', paths: { id: '=ev4' } },
  { name: 'reconnected page closes', stream: 'close', from: 'late' },
  { name: 'the deleted note is gone', path: '/api/notes/pontoon-c-electrics', headers: J, expect: 410 },
  { name: 'search no longer finds it', path: '/api/search?q=pontoon', headers: J, expect: 200 },
  { name: 'the list shows the saved notes first', path: '/api/notes?limit=3', headers: J, expect: 200 },

  // --- the nightly job, as cron calls it
  { name: 'no sitemap before the first nightly run', path: '/sitemap.xml', expect: 404 },
  { name: 'nightly job without the token', method: 'POST', path: '/internal/cron/nightly', expect: 401 },
  { name: 'nightly job with a wrong token', method: 'POST', path: '/internal/cron/nightly', headers: { authorization: 'Bearer nope' }, expect: 401 },
  { name: 'the scheduler only POSTs', path: '/internal/cron/nightly', headers: { authorization: CRON }, keep: ['allow'], expect: 405 },
  { name: 'nightly job: prunes revisions, purges old deletes, writes sitemap and feed', method: 'POST', path: '/internal/cron/nightly', headers: { authorization: CRON }, paths: { started_at: `:${TS}`, finished_at: `:${TS}` }, expect: 200 },
  { name: 'sitemap', path: '/sitemap.xml', vol: ['rigging-checklist</loc><lastmod>{{:\\d{4}-\\d\\d-\\d\\d}}', 'galley-rota</loc><lastmod>{{:\\d{4}-\\d\\d-\\d\\d}}'], expect: 200 },
  { name: 'Atom feed', path: '/feed.xml', expect: 200 },
  { name: 'a note deleted 30+ days ago is purged for good', path: '/api/notes/old-mooring-fees', headers: J, expect: 404 },
  { name: 'only the newest 10 revisions are kept', path: '/api/notes/tide-and-current-tables/revisions', headers: J, expect: 200 },

  // --- addresses that do not exist
  { name: 'wrong method on an API address', method: 'DELETE', path: '/api/search', headers: J, keep: ['allow'], expect: 405 },
  { name: 'unknown API address', path: '/api/nothing-here', headers: J, expect: 404 },
];

await record(site, original, steps);
