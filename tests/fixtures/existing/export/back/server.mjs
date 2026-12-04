// The original back end of the "export" fixture: what the old CMS's web server did for a static export.
// Node 22, no packages.
//
//   EXPORT_DIR=<out>/site INQUIRIES_FILE=<file> PORT=8080 node back/server.mjs
//
// - Every file under EXPORT_DIR is served as it is. "/" and "/en/" are their index.html. An unknown
//   address gets the site's own 404.html with status 404.
// - archive.html?q=... (and en/archive.html?q=...) is the search page with results written into it, between
//   <!--results--> and <!--/results-->. The old CMS searched the title and the text of every item page in
//   the page's language. Without q (or with only spaces) the page is served as it is.
// - POST /inquiry.php takes the inquiry form (application/x-www-form-urlencoded). If something is missing
//   it answers the old CMS's way: a page that shows an alert and goes back. Otherwise it appends the
//   inquiry as one JSON line to INQUIRIES_FILE and redirects to the thank-you page of the form's language.
// - Any other method is 405.
import fs from 'node:fs';
import path from 'node:path';
import http from 'node:http';

const ROOT = path.resolve(process.env.EXPORT_DIR || 'site');
const INQUIRIES = process.env.INQUIRIES_FILE || path.join(ROOT, '..', 'inquiries.jsonl');
const TYPES = { '.html': 'text/html', '.css': 'text/css', '.js': 'application/javascript', '.jpg': 'image/jpeg', '.png': 'image/png', '.ico': 'image/x-icon', '.txt': 'text/plain' };
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
const strip = (html, gap = ' ') => html.replace(/<[^>]*>/g, gap).replace(/&nbsp;/g, ' ').replace(/&gt;/g, '>').replace(/&lt;/g, '<').replace(/&quot;/g, '"').replace(/&amp;/g, '&').replace(/\s+/g, ' ').trim();

// ---------------------------------------------------------------- search
// The index is read from the item pages themselves, once, on the first search.
let index = null;
function searchIndex() {
  if (index) return index;
  index = {};
  for (const [lang, dir] of [['zh', ROOT], ['en', path.join(ROOT, 'en')]]) {
    index[lang] = fs.readdirSync(dir).map((f) => /^show-[a-z]+-(\d+)-1\.html$/.exec(f)).filter(Boolean).map(([file, id]) => {
      const html = fs.readFileSync(path.join(dir, file), 'utf8');
      const end = html.indexOf('<div class="ask">') >= 0 ? html.indexOf('<div class="ask">') : html.indexOf('<div class="foot">');
      const show = html.slice(html.indexOf('<div class="show">'), end);   // title, values and text; not the form
      const title = strip(/<h1 class="title">([\s\S]*?)<\/h1>/.exec(html)?.[1] ?? '');
      const meta = strip(/<ul class="params">\s*<li>([\s\S]*?)<\/li>/.exec(html)?.[1] ?? /<p class="date">([\s\S]*?)<\/p>/.exec(html)?.[1] ?? '', '');
      return { id: Number(id), file, title, meta, text: strip(show).toLowerCase() };
    }).sort((a, b) => b.id - a.id);
  }
  return index;
}
function searchPage(file, lang, q) {
  const words = q.toLowerCase().split(/\s+/).filter(Boolean);
  const hits = searchIndex()[lang].filter((it) => words.every((w) => it.text.includes(w)));
  const head = lang === 'zh' ? `<p class="count">找到 ${hits.length} 条与“${esc(q)}”相关的结果</p>` : `<p class="count">${hits.length} result${hits.length === 1 ? '' : 's'} for “${esc(q)}”</p>`;
  const list = hits.length
    ? `<ul class="results">\n${hits.map((it) => `<li><a href="${it.file}">${esc(it.title)}</a> <span class="meta">${esc(it.meta)}</span></li>`).join('\n')}\n</ul>`
    : `<p class="none">${lang === 'zh' ? '没有找到相关内容，请换个关键词试试。' : 'Nothing found. Try another word.'}</p>`;
  return fs.readFileSync(file, 'utf8').replace(/<!--results-->[\s\S]*?<!--\/results-->/, `<!--results-->${head}\n${list}<!--/results-->`);
}

// ---------------------------------------------------------------- the inquiry form
function alertPage(message) {
  return `<!DOCTYPE html>\n<html><head><meta charset="utf-8"></head><body><script>alert(${JSON.stringify(message)});history.go(-1);</script></body></html>\n`;
}
function inquiry(body, res) {
  const f = Object.fromEntries(new URLSearchParams(body));
  const v = (k) => (f[k] || '').trim(), en = v('lang') === 'en';
  const say = (zh, english) => { res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }); res.end(alertPage(en ? english : zh)); };
  if (!v('name') || !v('message')) return say('请填写姓名和留言内容！', 'Please fill in your name and your message.');
  if (!v('email') && !v('phone')) return say('请填写邮箱或电话，方便我们回复您！', 'Please give an email address or a phone number so that we can reply.');
  if (v('email') && !/^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(v('email'))) return say('邮箱格式不正确！', 'That email address does not look right.');
  if (v('message').length > 3000) return say('留言内容太长了！', 'Your message is too long.');
  const row = { sent_at: new Date().toISOString().slice(0, 19).replace('T', ' '), lang: en ? 'en' : 'zh', product: v('product'), name: v('name'), company: v('company'), email: v('email'), phone: v('phone'), country: v('country'), message: v('message') };
  fs.appendFileSync(INQUIRIES, JSON.stringify(row) + '\n');
  res.writeHead(302, { location: en ? '/en/thanks.html' : '/thanks.html' });
  res.end();
}

// ---------------------------------------------------------------- files
function send(res, status, file, head, data) {
  res.writeHead(status, { 'content-type': TYPES[path.extname(file)] || 'application/octet-stream', 'content-length': data.length });
  res.end(head ? undefined : data);
}
http.createServer((req, res) => {
  const url = new URL(req.url, 'http://x');
  let p;
  try { p = decodeURIComponent(url.pathname); } catch { p = '/\0'; }
  if (req.method === 'POST' && p === '/inquiry.php') {
    let body = '';
    req.setEncoding('utf8');
    req.on('data', (c) => { body += c; if (body.length > 65536) req.destroy(); });
    req.on('end', () => inquiry(body, res));
    return;
  }
  if (req.method !== 'GET' && req.method !== 'HEAD') { res.writeHead(405, { allow: 'GET, HEAD' }); return res.end(); }
  const head = req.method === 'HEAD';
  let file = path.join(ROOT, p);
  const inside = !p.includes('\0') && (file === ROOT || file.startsWith(ROOT + path.sep));
  if (inside && fs.existsSync(file) && fs.statSync(file).isDirectory()) {
    if (!p.endsWith('/')) { res.writeHead(301, { location: p + '/' }); return res.end(); }
    file = path.join(file, 'index.html');
  }
  if (!inside || !fs.existsSync(file) || !fs.statSync(file).isFile()) return send(res, 404, '404.html', head, fs.readFileSync(path.join(ROOT, '404.html')));
  const q = (url.searchParams.get('q') || '').trim(), rel = path.relative(ROOT, file).split(path.sep).join('/');
  if (q && (rel === 'archive.html' || rel === 'en/archive.html')) return send(res, 200, file, head, Buffer.from(searchPage(file, rel === 'archive.html' ? 'zh' : 'en', q)));
  send(res, 200, file, head, fs.readFileSync(file));
}).listen(Number(process.env.PORT) || 8080, '127.0.0.1');
