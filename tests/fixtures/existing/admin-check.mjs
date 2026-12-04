// Checks what an admin shows for a handed-over site against that site's EXPECTED-ADMIN.json. Node 22, no packages.
//
//   node tests/fixtures/existing/admin-check.mjs <shop|clinic|notes|export> <snapshot.json>
//
// For export, EXPECTED-ADMIN.json is in the generated folder: EXPORT=<out> names it; without EXPORT the small
// preset is generated first (as in check.mjs).
//
// EXPECTED-ADMIN.json is written from the site's point of view: what someone running the site must find in
// its admin once the site is handed over. The snapshot is what the admin shows, written out by whoever reads
// the admin (a test, through the admin's own API or pages). Take it right after the hand-over, on the site's
// data as handed over (db/ freshly loaded, or a freshly generated export), before check.mjs or browser.mjs
// adds orders, appointments, inquiries or edits. Snapshot format:
//
//   { "lists": [ { "name": "Products",
//                  "fields": [ { "name": "Title", "kind": "text", "languages": ["zh", "en"] }, ... ],
//                  "rows": [ { "Title": { "zh": "...", "en": "..." }, "Price": 12.45, ... }, ... ] } ],
//     "pictures": [ { "sha256": "<of the file's bytes>", "used_by": [ { "list": "Products", "row": 3 } ] } ],
//     "forms": [ { "name": "Inquiry", "action": "POST /inquiry.php", "fields": ["name", ...], "stores_into": "Inquiries" } ] }
//
//   kind       text, long_text, rich_text, markdown, number, money, boolean, date, datetime, choice, choices,
//              link (to a row of another list), links, email, phone, url, picture, pictures, file, rows (a list
//              inside each row), secret (never shown, only replaced)
//   languages  only for a field whose value has a version per language
//   values     text: a string (rich text may be HTML); a value per language: { "zh": ..., "en": ... };
//              number or money: a number (12.45, not cents) or a string of one; boolean: true or false;
//              date: "YYYY-MM-DD"; datetime: ISO 8601 with Z or an offset; choice: its text; link: the linked
//              row's shown text; choices or links: an array of those; picture(s): sha256 (an array, in order);
//              rows: an array of row objects
//              (in EXPECTED-ADMIN.json a value may also be {"$any": [...]}: any one of them, or {"$set": [...]}:
//              these, in any order)
//   used_by    list: the list's name exactly as this snapshot gives it; row: the index of the row in its rows
//
// How expectations are matched:
//   names      a list, field or form is found by any of its names, ignoring case, spaces, "_" and "-" and a
//              final "s". A list marked or_inside may instead be a field of kind rows in that other list. A list
//              found by none of its names fails; if another list has all its fields, the rest is checked on that.
//   rows       the exact count, or one of the counts given.
//   fields     each must be there (unless optional) with one of the kinds given.
//   samples    "where" finds one row; every value in "values" must match it. Text is compared with markup
//              removed and white space collapsed; numbers within half a cent; date-times as instants.
//   pictures   count: how many different pictures (by sha256) the admin holds, not counting may_also_show.
//              Each sample must be there; a sample with used_by must be used by that list's matching row.
//   forms      found by action ("POST /path", where <id> stands for a number and <slug> for a path segment); the expected fields must all be
//              listed; stores_into names the list that each sent form adds a row to (null: nothing stored).
//   must_not_show   patterns that must not appear anywhere in the snapshot (password hashes, key hashes).
//   not_lists       names of tables that are machinery, not content: none may be a list.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const norm = (s) => String(s).toLowerCase().replace(/[\s_\-]+/g, '').replace(/s$/, '');
const named = (names, name) => names.some((n) => norm(n) === norm(name));
const plain = (s) => String(s).replace(/<[^>]*>/g, ' ').replace(/&nbsp;/g, ' ').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&').replace(/\s+/g, ' ').trim();
const kinds = (k) => (Array.isArray(k) ? k : [k]);
const show = (v) => JSON.stringify(v)?.slice(0, 160);

function same(exp, act) {
  if (exp?.$any) return exp.$any.some((e) => same(e, act));                       // any one of these
  if (exp?.$set) return Array.isArray(act) && act.length === exp.$set.length && exp.$set.every((e) => act.some((a) => same(e, a)));   // in any order
  if (exp === null) return act === null || act === undefined || act === '';
  if (act === undefined || act === null) return false;
  if (Array.isArray(exp)) return Array.isArray(act) ? exp.length === act.length && exp.every((e, i) => same(e, act[i])) : exp.length === 1 && same(exp[0], act);   // one picture may be a picture field
  if (typeof exp === 'object') return typeof act === 'object' ? Object.keys(exp).every((k) => same(exp[k], act[Object.keys(act).find((a) => norm(a) === norm(k))])) : Object.values(exp).some((v) => same(v, act));   // a link may show one language
  if (typeof exp === 'number') { const n = typeof act === 'number' ? act : Number(String(act).replace(/[^\d.\-]/g, '')); return Math.abs(n - exp) < 0.005; }
  if (typeof exp === 'boolean') return act === exp || ['true', 'yes', '1'].includes(String(act).toLowerCase()) === exp;
  if (/^\d{4}-\d\d-\d\dT\d\d:\d\d(:\d\d)?(Z|[+-]\d\d:\d\d)$/.test(exp)) return Date.parse(exp) === Date.parse(act);
  if (/^\d{4}-\d\d-\d\d$/.test(exp)) return String(act).slice(0, 10) === exp;
  if (typeof act === 'object' && !Array.isArray(act)) return Object.values(act).some((v) => same(exp, v));   // a link shown as a row
  return plain(exp) === plain(act);
}

export function check(expected, snap) {
  const errors = [], lists = snap.lists || [];
  const findList = (names) => lists.find((l) => named(names, l.name));
  const fieldOf = (list, f) => (list.fields || []).find((x) => named(f.names, x.name));
  const taken = new Set(expected.lists.map((e) => findList(e.names)).filter(Boolean));
  function checkList(e, required) {
    const at = `list ${e.names[0]}`;
    let list = findList(e.names), rows, fields;
    if (list) { rows = list.rows || []; fields = list.fields || []; }
    else if (e.or_inside) {
      const parent = findList(expected.lists.find((l) => l.names[0] === e.or_inside).names);
      const inner = parent && (parent.fields || []).find((f) => named(e.names, f.name) && f.kind === 'rows');
      if (inner) { rows = parent.rows.flatMap((r) => r[inner.name] || []); fields = inner.fields || []; list = { name: inner.name, fields, rows }; }
    }
    if (!list && required) {                                    // under another name: say so, and check the rest on it
      list = lists.find((l) => !taken.has(l) && (e.fields || []).some((f) => !f.optional) && e.fields.every((f) => f.optional || fieldOf(l, f)));
      if (list) { errors.push(`${at}: not in the admin by any of its names; checked as list ${list.name}, which has all its fields`); rows = list.rows || []; fields = list.fields || []; }
    }
    if (!list) { if (required) errors.push(`${at}: not in the admin`); return; }
    for (const n of e.not_rows || []) if (rows.some((r) => Object.values(r).some((v) => same(n, v)))) errors.push(`${at}: shows ${show(n)}, which is not a row of it`);
    const want = Array.isArray(e.rows) ? e.rows : [e.rows];
    if (!want.includes(rows.length)) errors.push(`${at}: ${rows.length} rows, want ${want.join(' or ')}`);
    const key = {};
    for (const f of e.fields || []) {
      const got = fields.find((x) => named(f.names, x.name));
      if (!got) { if (!f.optional) errors.push(`${at}: no field ${f.names[0]}`); continue; }
      key[f.names[0]] = got.name;
      if (!kinds(f.kind).includes(got.kind)) errors.push(`${at}: field ${got.name} is ${got.kind}, want ${kinds(f.kind).join(' or ')}`);
      for (const lang of f.languages || []) if (!(got.languages || []).includes(lang)) errors.push(`${at}: field ${got.name} has no ${lang} version`);
    }
    for (const s of e.samples || []) {
      const match = (r, obj) => Object.entries(obj).every(([k, v]) => key[k] && same(v, r[key[k]]));
      const row = rows.find((r) => match(r, s.where));
      if (!row) { errors.push(`${at}: no row where ${show(s.where)}`); continue; }
      for (const [k, v] of Object.entries(s.values || {})) {
        if (!key[k]) continue;                                  // an optional field the admin does not have
        if (!same(v, row[key[k]])) errors.push(`${at} where ${show(s.where)}: ${k} is ${show(row[key[k]])}, want ${show(v)}`);
      }
    }
    return { list, key };
  }
  const found = {};
  for (const e of expected.lists) found[e.names[0]] = checkList(e, true);
  for (const e of expected.optional_lists || []) checkList(e, false);
  for (const n of expected.not_lists || []) for (const l of lists) if (norm(l.name) === norm(n)) errors.push(`list ${l.name}: machinery, not content`);
  const text = JSON.stringify(snap);
  for (const p of expected.must_not_show || []) if (new RegExp(p).test(text)) errors.push(`the admin shows something matching ${p}`);

  const p = expected.pictures, pics = snap.pictures || [];
  const extra = new Set(p.may_also_show || []), shas = new Set(pics.map((x) => x.sha256).filter((s) => !extra.has(s)));
  if (shas.size !== p.count) errors.push(`pictures: ${shas.size} (not counting ${extra.size} allowed extra), want ${p.count}`);
  for (const s of p.samples || []) {
    const pic = pics.find((x) => x.sha256 === s.sha256);
    if (!pic) { errors.push(`picture ${s.file}: not in the admin`); continue; }
    if (!s.used_by) continue;
    const e = expected.lists.find((l) => l.names[0] === s.used_by.list), f = found[s.used_by.list];
    const ok = f && (pic.used_by || []).some((u) => norm(u.list) === norm(f.list.name) && f.list.rows[u.row] && Object.entries(s.used_by.where).every(([k, v]) => f.key[k] && same(v, f.list.rows[u.row][f.key[k]])));
    if (!ok) errors.push(`picture ${s.file}: not shown as used by ${s.used_by.list} where ${show(s.used_by.where)}`);
  }

  const slash = (a) => String(a).trim().replace(/^(\w+)\s+\/?/, '$1 /');
  const action = (a) => new RegExp(`^${slash(a).replace(/[.*+?^${}()|[\]\\]/g, '\\$&').replace(/<id>/g, '(\\d+|<id>)').replace(/<[a-z]+>/g, '([^/\\s]+)')}/?$`, 'i');
  for (const f of expected.forms || []) {
    const got = (snap.forms || []).find((x) => action(f.action).test(slash(x.action)));
    if (!got) { errors.push(`form ${f.names[0]} (${f.action}): not in the admin`); continue; }
    const missing = f.fields.filter((n) => !(got.fields || []).includes(n));
    if (missing.length) errors.push(`form ${f.names[0]}: fields ${missing.join(', ')} missing`);
    const into = f.stores_into && expected.lists.find((l) => l.names[0] === f.stores_into);
    if (f.stores_into === null ? got.stores_into : !(got.stores_into && named(into.names, got.stores_into))) errors.push(`form ${f.names[0]}: stores into ${got.stores_into ?? 'nothing'}, want ${f.stores_into ?? 'nothing'}`);
  }
  return errors;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [site, snapFile] = process.argv.slice(2);
  if (!site || !snapFile) { console.error('usage: admin-check.mjs <shop|clinic|notes|export> <snapshot.json>'); process.exit(2); }
  const here = path.dirname(fileURLToPath(import.meta.url));
  const dir = site === 'export' ? await (await import('./export/generate.mjs')).exportDir() : path.join(here, site);
  const expected = JSON.parse(fs.readFileSync(path.join(dir, 'EXPECTED-ADMIN.json'), 'utf8'));
  const errors = check(expected, JSON.parse(fs.readFileSync(snapFile, 'utf8')));
  for (const e of errors) console.log(`FAIL  ${e}`);
  console.log(errors.length ? `\n${errors.length} failed` : `${site}: the admin shows what the site needs`);
  process.exit(errors.length ? 1 : 0);
}
