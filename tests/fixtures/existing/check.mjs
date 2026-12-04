// Checks the existing-site fixtures. Node 22, no packages.
//
//   node tests/fixtures/existing/check.mjs
//       every site: check front.sha256, start the original back end on a free port with a fresh copy of its
//       SQLite database, replay journey.json against it, stop it.
//   BASE=http://127.0.0.1:8080 SITE=shop node tests/fixtures/existing/check.mjs
//       one site: check front.sha256, replay journey.json against a server that is already running at BASE
//       (on a database freshly loaded from the site's db/ files: the journey expects the seed rows).
//
// The export site is generated, not stored (export/generate.mjs): front.sha256 and journey.json are in the
// generated folder. EXPORT=<out> checks one generated with any size; without EXPORT the small preset is
// generated into a temporary folder first. A server at BASE must have been handed that same <out>/site.
//
// Prints each step with ok or FAIL and why; exits 1 if anything failed. What "strict" means is written at
// the top of journey.mjs.
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { replay, startOriginal } from './journey.mjs';
import { exportDir } from './export/generate.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const SITES = ['shop', 'clinic', 'notes', 'export'];
const { BASE, SITE } = process.env;
if (BASE && !SITE) { console.error('BASE needs SITE (one of: ' + SITES.join(', ') + ')'); process.exit(2); }
if (SITE && !SITES.includes(SITE)) { console.error(`unknown SITE ${SITE}`); process.exit(2); }

const files = (dir) => fs.readdirSync(dir, { withFileTypes: true, recursive: true })
  .filter((e) => e.isFile()).map((e) => path.relative(path.dirname(dir), path.join(e.parentPath, e.name)).split(path.sep).join('/'));

// front.sha256 lists every file of the deployed front end (front/, or site/ for the export); none may change,
// go missing or be added.
function checkFront(siteDir) {
  const listed = new Map(fs.readFileSync(path.join(siteDir, 'front.sha256'), 'utf8').trim().split('\n')
    .map((l) => { const [hash, ...p] = l.split(/\s+/); return [p.join(' '), hash]; }));
  const errors = [];
  const present = files(path.join(siteDir, [...listed.keys()][0].split('/')[0]));
  for (const f of present) {
    if (!listed.has(f)) { errors.push(`${f}: not in front.sha256`); continue; }
    const got = crypto.createHash('sha256').update(fs.readFileSync(path.join(siteDir, f))).digest('hex');
    if (got !== listed.get(f)) errors.push(`${f}: changed (sha256 ${got})`);
  }
  for (const f of listed.keys()) if (!present.includes(f)) errors.push(`${f}: missing`);
  console.log(`${errors.length ? 'FAIL' : '  ok'}     front.sha256  ${listed.size} files${errors.map((e) => `\n         ${e}`).join('')}`);
  return errors.length ? 1 : 0;
}

let failed = 0;
for (const site of SITE ? [SITE] : SITES) {
  const siteDir = site === 'export' ? await exportDir() : path.join(here, site);
  console.log(`\n== ${site}${BASE ? ` at ${BASE}` : ' (original back end)'}`);
  failed += checkFront(siteDir);
  const journey = JSON.parse(fs.readFileSync(path.join(siteDir, 'journey.json'), 'utf8'));
  if (BASE) { failed += await replay(journey, BASE.replace(/\/$/, '')); continue; }
  const server = await startOriginal(siteDir, journey.original);
  try {
    const f = await replay(journey, server.base);
    if (f) console.log(`--- back end log\n${server.logs()}`);
    failed += f;
  } finally { await server.stop(); }
}
console.log(failed ? `\n${failed} failed` : '\nall passed');
process.exit(failed ? 1 : 0);
