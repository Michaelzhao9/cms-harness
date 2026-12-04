// Writes the "export" fixture: a static export of a small pottery studio's site, the kind an old CMS
// leaves behind when it is switched off. All content is written into the pages; there is no database
// and no API. The same input always gives the same bytes.
//
//   node tests/fixtures/existing/export/generate.mjs --out <dir> [--preset small|large]
//        [--items N] [--pictures M] [--megabytes S] [--big-file-mb B] [--seed X]
//
//   small (default)  60 items, 150 pictures, about 0.5 MB
//   large            720 items, 3,200 pictures, 375 MB, one 8 MB picture: the shape of a real export
//                    (about 4,800 files), past 50 MB a project, 5 MB a file and 2,000 files
//   any size         e.g. --items 3000 --pictures 6000 --megabytes 300
//
// N items are about nine in ten products in four categories and one in ten news posts. Each product has
// 1 to 5 pictures and each news post 1, so N <= M <= about 4.6 N. --megabytes pads the item pictures (with
// comment segments, so they stay valid JPEG and PNG files) until the whole site is that size.
//
// <out>/site/               the export: exactly what is handed over (zip this folder)
// <out>/front.sha256        sha256 of every file under site/
// <out>/journey.json        what ../check.mjs replays: every file served unchanged, unknown pages 404, then
//                           search and the inquiry form, recorded from the original back end (back/server.mjs)
// <out>/browser.json        what ../browser.mjs runs: browsing, search, language switch, the inquiry form
// <out>/EXPECTED-ADMIN.json what the admin must show once the site is handed over (../admin-check.mjs)
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import zlib from 'node:zlib';
import crypto from 'node:crypto';
import { parseArgs } from 'node:util';
import { fileURLToPath } from 'node:url';
import { record } from '../journey.mjs';

const PRESETS = { small: { items: 60, pictures: 150, megabytes: 0, bigFileMb: 0 }, large: { items: 720, pictures: 3200, megabytes: 375, bigFileMb: 8 } };
const sha = (b) => crypto.createHash('sha256').update(b).digest('hex');

// ---------------------------------------------------------------- deterministic randomness
function rng(seed) { let s = seed >>> 0 || 1; return () => { s ^= s << 13; s >>>= 0; s ^= s >>> 17; s ^= s << 5; s >>>= 0; return s / 2 ** 32; }; }
function noise(n, seed) { // incompressible padding, so a zip of a big export stays big
  const words = new Uint32Array(Math.ceil(n / 4)); let s = seed >>> 0 || 1;
  for (let i = 0; i < words.length; i++) { s ^= s << 13; s >>>= 0; s ^= s >>> 17; s ^= s << 5; s >>>= 0; words[i] = s; }
  return Buffer.from(words.buffer, 0, n);
}

// ---------------------------------------------------------------- pictures
// A picture is a grid of flat 8x8 blocks: a colour wash plus the picture's number written as light and dark
// blocks, so every picture looks different and has different bytes.
function pattern(index, w, h, hue) {
  const bw = w / 8, bh = h / 8, px = [];
  const hsl = (H, S, L) => { const k = (n) => (n + H / 30) % 12, a = S * Math.min(L, 1 - L); return [0, 8, 4].map((n) => Math.round(255 * (L - a * Math.max(-1, Math.min(k(n) - 3, 9 - k(n), 1))))); };
  for (let by = 0; by < bh; by++) for (let bx = 0; bx < bw; bx++) {
    const k = (bh - 1 - by) * 8 + bx, bit = bx < 8 && k < (index < 65536 ? 16 : 24) ? (index >> k) & 1 : -1;   // 16 bits in the bottom two rows (past 65,535, 24 in three)
    px.push(bit === 1 ? [250, 248, 240] : bit === 0 ? [40, 36, 30] : hsl((hue + bx * 4 + by * 6) % 360, 0.45, 0.35 + 0.4 * (bx + by) / (bw + bh)));
  }
  return { bw, bh, px };
}
// Baseline JPEG with only DC coefficients (each 8x8 block one colour): small, valid, no DCT needed.
function jpeg(index, hue, padTo = 0) {
  const { bw, bh, px } = pattern(index, 64, 48, hue);
  const DC_BITS = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0], DC_VALS = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
  const codes = {}; let code = 0, k = 0;
  for (let len = 1; len <= 16; len++) { for (let i = 0; i < DC_BITS[len - 1]; i++) codes[DC_VALS[k++]] = [code++, len]; code <<= 1; }
  const out = []; let acc = 0, n = 0;
  const put = (v, len) => { for (let i = len - 1; i >= 0; i--) { acc = (acc << 1) | ((v >> i) & 1); if (++n === 8) { out.push(acc); if (acc === 0xff) out.push(0); acc = 0; n = 0; } } };
  const pred = [0, 0, 0];
  for (const [r, g, b] of px) {
    const ycc = [0.299 * r + 0.587 * g + 0.114 * b, 128 - 0.168736 * r - 0.331264 * g + 0.5 * b, 128 + 0.5 * r - 0.418688 * g - 0.081312 * b];
    ycc.forEach((v, c) => {
      const dc = Math.round(v - 128), diff = dc - pred[c]; pred[c] = dc;      // quantiser 8: DC = 8 * mean / 8
      const cat = diff === 0 ? 0 : Math.floor(Math.log2(Math.abs(diff))) + 1;
      put(...codes[cat]); if (cat) put(diff > 0 ? diff : diff + (1 << cat) - 1, cat);
      put(0, 1);                                                                 // end of block: the AC table's only code
    });
  }
  if (n) put(0x7f, 8 - n);
  const seg = (m, body) => { const b = Buffer.from(body); return Buffer.concat([Buffer.from([0xff, m, (b.length + 2) >> 8, (b.length + 2) & 255]), b]); };
  const head = [Buffer.from([0xff, 0xd8]), seg(0xe0, [0x4a, 0x46, 0x49, 0x46, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0])];
  const tail = [seg(0xdb, [0, ...Array(64).fill(8)]),
    seg(0xc0, [8, 0, bh * 8, 0, bw * 8, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]),
    seg(0xc4, [0x00, ...DC_BITS, ...DC_VALS, 0x10, 1, ...Array(15).fill(0), 0]),
    seg(0xda, [3, 1, 0, 2, 0, 3, 0, 0, 63, 0]), Buffer.from(out), Buffer.from([0xff, 0xd9])];
  let size = head.concat(tail).reduce((a, b) => a + b.length, 0);
  const pads = [];
  for (let s = index * 7919 + 1; size + 4 < padTo; s++) { const len = Math.min(65533, padTo - size - 4); pads.push(seg(0xfe, noise(len, s))); size += len + 4; }
  return Buffer.concat([...head, ...pads, ...tail]);
}
function png(index, hue, padTo = 0, w = 64, h = 48) {
  const { bw, px } = pattern(index, w, h, hue);
  const raw = Buffer.alloc((w * 3 + 1) * h);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) raw.set(px[Math.floor(y / 8) * bw + Math.floor(x / 8)], y * (w * 3 + 1) + 1 + x * 3);
  const chunk = (type, data) => { const b = Buffer.alloc(12 + data.length); b.writeUInt32BE(data.length); b.write(type, 4, 'latin1'); data.copy(b, 8); b.writeUInt32BE(zlib.crc32(b.subarray(4, 8 + data.length)), 8 + data.length); return b; };
  const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(w); ihdr.writeUInt32BE(h, 4); ihdr.set([8, 2, 0, 0, 0], 8);
  const parts = [Buffer.from([0x89, 0x50, 0x4e, 0x47, 13, 10, 26, 10]), chunk('IHDR', ihdr), chunk('IDAT', zlib.deflateSync(raw, { level: 9 })), chunk('IEND', Buffer.alloc(0))];
  const size = parts.reduce((a, b) => a + b.length, 0);
  if (padTo > size + 12) parts.splice(2, 0, chunk('prVt', noise(padTo - size - 12, index * 104729 + 3)));   // private ancillary chunk: viewers skip it
  return Buffer.concat(parts);
}

// ---------------------------------------------------------------- invented content, in Chinese and English
const SERIES = [['青岚', 'Blue Haze'], ['松烟', 'Pine Smoke'], ['月白', 'Moon White'], ['秋水', 'Autumn Water'], ['山影', 'Hill Shadow'], ['晚霞', 'Evening Glow'], ['竹溪', 'Bamboo Creek'], ['素心', 'Plain Heart'], ['雪窗', 'Snow Window'], ['苔痕', 'Moss Trace']];
const CLAYS = [['炻器', 'Stoneware'], ['白瓷', 'Porcelain'], ['紫砂', 'Purple clay'], ['粗陶', 'Earthenware'], ['柴烧陶', 'Wood-fired clay']];
const GLAZES = [['青瓷釉', 'Celadon'], ['天目釉', 'Tenmoku'], ['草木灰釉', 'Ash glaze'], ['哑光白釉', 'Matte white'], ['铁锈红釉', 'Rust red'], ['无釉', 'Unglazed']];
const CATEGORIES = [
  { slug: 'teaware', code: 'T', zh: '茶器', en: 'Teaware', nouns: [['茶杯', 'Tea Cup'], ['公道杯', 'Pitcher'], ['盖碗', 'Lidded Bowl'], ['茶壶', 'Teapot'], ['茶罐', 'Tea Caddy']] },
  { slug: 'vases', code: 'V', zh: '花器', en: 'Vases', nouns: [['梅瓶', 'Plum Vase'], ['花插', 'Flower Holder'], ['长颈瓶', 'Long-neck Vase'], ['小花器', 'Bud Vase']] },
  { slug: 'tableware', code: 'B', zh: '餐具', en: 'Tableware', nouns: [['饭碗', 'Rice Bowl'], ['汤盘', 'Soup Plate'], ['餐盘', 'Dinner Plate'], ['小碟', 'Small Dish']] },
  { slug: 'tiles', code: 'L', zh: '瓷砖', en: 'Tiles', nouns: [['花砖', 'Patterned Tile'], ['墙砖', 'Wall Tile'], ['杯垫砖', 'Coaster Tile']] },
];
const NEWS = { slug: 'news', zh: '新闻动态', en: 'News' };
const SITE = { zh: '苇汀窑', en: 'Weiting Kiln', email: 'hello@weiting-kiln.example', phone: '0000-555-0199', addressZh: '苇汀路 18 号 工坊二楼', addressEn: '2F Workshop, 18 Weiting Road' };
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];

function makeItems(nItems, nPictures, r) {
  const nNews = nItems < 2 ? 0 : Math.max(1, Math.round(nItems / 10)), nProducts = nItems - nNews;
  if (nPictures < nItems || nPictures > nProducts * 5 + nNews) throw new Error(`--pictures must be between ${nItems} and ${nProducts * 5 + nNews} for ${nItems} items`);
  const pick = (xs) => xs[Math.floor(r() * xs.length)];
  const items = []; let id = 100, t = Date.UTC(2019, 2, 1), newsSoFar = 0;
  const span = (Date.UTC(2026, 9, 31) - t) / nItems;
  const seq = {};
  for (let i = 0; i < nItems; i++) {
    id += 1 + Math.floor(r() * 3); t += Math.floor(span * (0.5 + r()));
    const date = new Date(t).toISOString().slice(0, 10);
    const isNews = nNews && (i % 10 === 9 || nProducts - (items.length - newsSoFar) <= 0) && newsSoFar < nNews;
    if (isNews) {
      newsSoFar++;
      const [y, m] = [Number(date.slice(0, 4)), Number(date.slice(5, 7))], s = pick(SERIES);
      const titles = [[`${m}月窑火开放日`, `Open kiln day in ${MONTHS[m - 1]}`], [`新系列「${s[0]}」上架`, `New series: ${s[1]}`], [`${y}年${m}月烧制记录`, `Firing notes, ${MONTHS[m - 1]} ${y}`], ['工坊夏季休息通知', 'The workshop closes for two summer weeks'], ['手作市集摊位预告', 'Find us at the riverside craft market']];
      const [zh, en] = pick(titles);
      items.push({ news: true, id, cat: NEWS, date, title: { zh, en },
        body: { zh: [`${zh}。`, `这一期我们整理了${s[0]}系列的新作，欢迎来工坊看看。`, '开放时间为周六上午十点至下午五点，无需预约。'], en: [`${en}.`, `We have set out the new pieces of the ${s[1]} series; come and see them in the workshop.`, 'Saturdays, 10 a.m. to 5 p.m. No booking needed.'] } });
      continue;
    }
    const cat = CATEGORIES[i % 4 === 3 && r() < 0.5 ? 3 : Math.floor(r() * 3)], noun = pick(cat.nouns), s = pick(SERIES), clay = pick(CLAYS), glaze = pick(GLAZES);
    seq[cat.code] = (seq[cat.code] || 0) + 1;
    const d = 6 + Math.floor(r() * 20), h = 3 + Math.floor(r() * 25);
    items.push({ id, cat, date, model: `WT-${cat.code}${String(seq[cat.code]).padStart(4, '0')}`,
      title: { zh: `${s[0]}${glaze[0].replace('釉', '')}${noun[0]}`, en: `${s[1]} ${glaze[1]} ${noun[1]}` },
      values: [['型号', 'Model', null], ['材质', 'Clay', clay], ['尺寸', 'Size', [`直径 ${d} 厘米，高 ${h} 厘米`, `Ø ${d} cm, H ${h} cm`]], ['釉色', 'Glaze', glaze]],
      body: { zh: [`这件${noun[0]}以${clay[0]}拉坯成型，施${glaze[0]}，经一千二百五十度还原烧成。`, `每件手作略有不同，釉色深浅随窑位变化。`, r() < 0.5 ? '可用洗碗机清洗，不宜明火直烧。' : '建议手洗，使用前以温水浸泡。'],
        en: [`This ${noun[1].toLowerCase()} is thrown in ${clay[1].toLowerCase()}, glazed in ${glaze[1].toLowerCase()} and reduction-fired at 1,250 °C.`, 'Every piece is made by hand, so each one differs a little; the glaze changes with its place in the kiln.', r() < 0.5 ? 'Dishwasher safe; not for open flame.' : 'Wash by hand; soak in warm water before first use.'] } });
  }
  // pictures: one each, the rest spread over products (at most five a product)
  items.forEach((it) => (it.pictureCount = 1));
  let left = nPictures - nItems;
  const products = items.filter((it) => !it.news);
  while (left > 0) { const it = products[Math.floor(r() * products.length)]; if (it.pictureCount < 5) { it.pictureCount++; left--; } }
  let p = 0;
  for (const it of items) {
    const month = it.date.slice(0, 7).replace('-', '');
    it.pictures = Array.from({ length: it.pictureCount }, (_, k) => ({ index: p < 60000 ? p++ : 6 + p++, ext: (it.id + k) % 8 === 0 ? 'png' : 'jpg', dir: month }));
    it.pictures.forEach((pic, k) => { pic.name = `${it.id.toString(36)}${k}${crypto.createHash('md5').update(`${it.id}/${k}`).digest('hex').slice(0, 10)}`; pic.path = `assets/uploads/${pic.dir}/${pic.name}.${pic.ext}`; });
  }
  return items;
}

// ---------------------------------------------------------------- pages
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
const L = {
  zh: { home: '首页', news: '新闻动态', about: '关于我们', contact: '联系我们', search: '搜索', other: 'EN', lang: 'zh-CN', more: '查看详情', prev: '上一页', next: '下一页', first: '首页', last: '尾页', page: (a, b) => `第 ${a} / ${b} 页`, model: '型号', date: '发布日期', inquiry: '询价留言', send: '提交', fields: { name: '姓名', company: '公司', email: '邮箱', phone: '电话', country: '国家/地区', message: '留言内容' }, results: '请输入关键词搜索产品与新闻。', thanks: '感谢您的留言，我们会在两个工作日内回复。', notFound: '页面不存在', back: '返回首页', featured: '新品推荐', latest: '最新动态', copy: '版权所有' },
  en: { home: 'Home', news: 'News', about: 'About us', contact: 'Contact', search: 'Search', other: '中文', lang: 'en', more: 'Details', prev: 'Previous', next: 'Next', first: 'First', last: 'Last', page: (a, b) => `Page ${a} of ${b}`, model: 'Model', date: 'Published', inquiry: 'Send an inquiry', send: 'Send', fields: { name: 'Name', company: 'Company', email: 'Email', phone: 'Phone', country: 'Country', message: 'Message' }, results: 'Type a word to search our pieces and news.', thanks: 'Thank you for your message. We will reply within two working days.', notFound: 'Page not found', back: 'Back to the home page', featured: 'New pieces', latest: 'Latest news', copy: 'All rights reserved' },
};
const PER_PAGE = 12;
function layout(lang, title, body, file) {
  const t = L[lang], up = lang === 'en' ? '../' : '';
  const other = lang === 'en' ? `../${file}` : `en/${file}`;
  const nav = [['index.html', t.home], ...CATEGORIES.map((c) => [`list-${c.slug}-1.html`, c[lang]]), [`list-news-1.html`, t.news], ['about.html', t.about], ['contact.html', t.contact]];
  return `<!DOCTYPE html>
<html lang="${t.lang}">
<head>
<meta charset="utf-8">
<meta http-equiv="X-UA-Compatible" content="IE=edge">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${esc(title)}</title>
<meta name="keywords" content="${esc(SITE[lang])},${lang === 'zh' ? '手作陶瓷,茶器,花器' : 'handmade ceramics, teaware, vases'}">
<link rel="stylesheet" href="${up}assets/css/site.css">
<link rel="shortcut icon" href="${up}favicon.ico">
</head>
<body class="lang-${lang}">
<div class="top"><div class="wrap">
  <a class="logo" href="index.html"><img src="${up}assets/images/logo.png" alt="${esc(SITE[lang])}"></a>
  <form class="search" action="archive.html" method="get"><input type="text" name="q" placeholder="${t.search}"><button type="submit">${t.search}</button></form>
  <a class="lang" href="${other}">${t.other}</a>
</div></div>
<div class="nav"><div class="wrap"><ul>
${nav.map(([href, label]) => `  <li><a href="${href}">${esc(label)}</a></li>`).join('\n')}
</ul></div></div>
${body}
<div class="foot"><div class="wrap">
  <p>${esc(lang === 'zh' ? SITE.addressZh : SITE.addressEn)} &nbsp; ${SITE.phone} &nbsp; <a href="mailto:${SITE.email}">${SITE.email}</a></p>
  <p>&copy; 2026 ${esc(SITE[lang])} ${t.copy}</p>
</div></div>
<script src="${up}assets/js/site.js"></script>
</body>
</html>
`;
}
const pic = (lang, p, alt) => `<img src="${lang === 'en' ? '../' : ''}${p.path}" alt="${esc(alt)}">`;
const showFile = (it) => `show-${it.cat.slug}-${it.id}-1.html`;
function inquiryForm(lang, product) {
  const t = L[lang], f = t.fields;
  return `<form class="inquiry" action="/inquiry.php" method="post">
  <input type="hidden" name="lang" value="${lang}">
${product ? `  <input type="hidden" name="product" value="${esc(product)}">\n` : ''}  <p><label>${f.name} *</label><input type="text" name="name"></p>
  <p><label>${f.company}</label><input type="text" name="company"></p>
  <p><label>${f.email}</label><input type="email" name="email"></p>
  <p><label>${f.phone}</label><input type="text" name="phone"></p>
  <p><label>${f.country}</label><input type="text" name="country"></p>
  <p><label>${f.message} *</label><textarea name="message" rows="5"></textarea></p>
  <p><button type="submit">${t.send}</button></p>
</form>`;
}
function itemPage(lang, it) {
  const t = L[lang], title = it.title[lang];
  const values = it.news ? `<p class="date">${t.date}：${it.date}</p>` : `<ul class="params">
${it.values.map(([zh, en, v]) => `  <li><span>${lang === 'zh' ? zh : en}${lang === 'zh' ? '：' : ': '}</span>${esc(v === null ? it.model : v[lang === 'zh' ? 0 : 1])}</li>`).join('\n')}
</ul>`;
  const gallery = `<div class="gallery">
  <div class="big">${pic(lang, it.pictures[0], title)}</div>
${it.pictures.length > 1 ? `  <ul class="thumbs">\n${it.pictures.map((p) => `    <li>${pic(lang, p, title)}</li>`).join('\n')}\n  </ul>\n` : ''}</div>`;
  const body = `<div class="wrap main">
<div class="crumb"><a href="index.html">${t.home}</a> &gt; <a href="list-${it.cat.slug}-1.html">${esc(it.cat[lang])}</a> &gt; ${esc(title)}</div>
<div class="show">
<h1 class="title">${esc(title)}</h1>
${gallery}
${values}
<div class="content">
${it.body[lang].map((p) => `<p>${esc(p)}</p>`).join('\n')}
</div>
</div>
${it.news ? '' : `<div class="ask"><h2>${t.inquiry}</h2>\n${inquiryForm(lang, it.model)}\n</div>`}
</div>`;
  return layout(lang, `${title} - ${SITE[lang]}`, body, showFile(it));
}
function card(lang, it) {
  return `  <li><a href="${showFile(it)}">${pic(lang, it.pictures[0], it.title[lang])}</a>
    <h3><a href="${showFile(it)}">${esc(it.title[lang])}</a></h3>
    <p class="meta">${it.news ? it.date : `${L[lang].model}：${it.model}`}</p></li>`;
}
function listPages(lang, cat, items) {
  const pages = Math.max(1, Math.ceil(items.length / PER_PAGE)), t = L[lang], out = [];
  for (let n = 1; n <= pages; n++) {
    const file = `list-${cat.slug}-${n}.html`, at = (k) => `list-${cat.slug}-${k}.html`;
    const pager = `<div class="pager"><a href="${at(1)}">${t.first}</a>${n > 1 ? `<a href="${at(n - 1)}">${t.prev}</a>` : ''}${Array.from({ length: pages }, (_, k) => k + 1).filter((k) => Math.abs(k - n) <= 3).map((k) => (k === n ? `<span class="on">${k}</span>` : `<a href="${at(k)}">${k}</a>`)).join('')}${n < pages ? `<a href="${at(n + 1)}">${t.next}</a>` : ''}<a href="${at(pages)}">${t.last}</a><span class="count">${t.page(n, pages)}</span></div>`;
    const body = `<div class="wrap main">
<div class="crumb"><a href="index.html">${t.home}</a> &gt; ${esc(cat[lang])}</div>
<h1 class="title">${esc(cat[lang])}</h1>
<ul class="${cat === NEWS ? 'newslist' : 'grid'}">
${items.slice((n - 1) * PER_PAGE, n * PER_PAGE).map((it) => card(lang, it)).join('\n')}
</ul>
${pager}
</div>`;
    out.push([file, layout(lang, `${cat[lang]} - ${SITE[lang]}`, body, file)]);
  }
  return out;
}
const ABOUT = { zh: ['苇汀窑是一间小小的陶瓷工坊，2015 年在河边的旧粮仓里点起第一窑。', '我们做日常用的茶器、花器和餐具，也接受小批量定制。每一件都由手工拉坯、修坯、施釉，在气窑或柴窑中烧成。', '欢迎周六来工坊参观。'], en: ['Weiting Kiln is a small pottery workshop. We fired our first kiln in 2015, in an old grain store by the river.', 'We make teaware, vases and tableware for everyday use, and take small custom orders. Every piece is thrown, trimmed and glazed by hand, and fired in a gas or wood kiln.', 'Visitors are welcome on Saturdays.'] };
function staticPages(lang, items) {
  const t = L[lang], up = lang === 'en' ? '../' : '';
  const products = items.filter((it) => !it.news).slice(-8).reverse(), news = items.filter((it) => it.news).slice(-5).reverse();
  const page = (file, title, body) => [file, layout(lang, title, `<div class="wrap main">\n${body}\n</div>`, file)];
  return [
    ['index.html', layout(lang, `${SITE[lang]} - ${lang === 'zh' ? '手作陶瓷' : 'Handmade ceramics'}`, `<div class="banner">
${[1, 2, 3].map((k) => `  <a href="list-${CATEGORIES[k - 1].slug}-1.html"><img src="${up}assets/images/banner-${k}.jpg" alt="${esc(CATEGORIES[k - 1][lang])}"></a>`).join('\n')}
</div>
<div class="wrap main">
<h2>${t.featured}</h2>
<ul class="grid">
${products.map((it) => card(lang, it)).join('\n')}
</ul>
<h2>${t.latest}</h2>
<ul class="newslist">
${news.map((it) => card(lang, it)).join('\n')}
</ul>
</div>`, 'index.html')],
    page('about.html', `${t.about} - ${SITE[lang]}`, `<h1 class="title">${t.about}</h1>\n<div class="content">\n<p><img src="${up}assets/images/about.jpg" alt="${esc(SITE[lang])}"></p>\n${ABOUT[lang].map((p) => `<p>${esc(p)}</p>`).join('\n')}\n</div>`),
    page('contact.html', `${t.contact} - ${SITE[lang]}`, `<h1 class="title">${t.contact}</h1>\n<div class="content">\n<p>${esc(lang === 'zh' ? SITE.addressZh : SITE.addressEn)}</p>\n<p>${t.fields.phone}${lang === 'zh' ? '：' : ': '}${SITE.phone}</p>\n<p>${t.fields.email}${lang === 'zh' ? '：' : ': '}<a href="mailto:${SITE.email}">${SITE.email}</a></p>\n</div>\n<h2>${t.inquiry}</h2>\n${inquiryForm(lang, null)}`),
    page('archive.html', `${t.search} - ${SITE[lang]}`, `<h1 class="title">${t.search}</h1>\n<form class="search-page" action="archive.html" method="get"><input type="text" name="q"><button type="submit">${t.search}</button></form>\n<div class="search-results" id="search-results"><!--results--><p class="hint">${t.results}</p><!--/results--></div>`),
    page('thanks.html', `${t.contact} - ${SITE[lang]}`, `<h1 class="title">${t.contact}</h1>\n<p class="thanks">${t.thanks}</p>\n<p><a href="index.html">${t.back}</a></p>`),
    page('404.html', `${t.notFound} - ${SITE[lang]}`, `<h1 class="title">${t.notFound}</h1>\n<p><a href="/${lang === 'en' ? 'en/' : ''}index.html">${t.back}</a></p>`),
  ];
}
const CSS = `/* site.css */
*{box-sizing:border-box}body{margin:0;font:14px/1.7 "PingFang SC","Microsoft YaHei",Arial,sans-serif;color:#333;background:#f7f4ef}
a{color:#6b4f2e;text-decoration:none}a:hover{text-decoration:underline}img{max-width:100%;border:0}
.wrap{width:1100px;max-width:100%;margin:0 auto;padding:0 15px}
.top{background:#fff}.top .wrap{display:flex;align-items:center;gap:20px;height:80px}.logo img{height:48px}
.search{margin-left:auto;display:flex}.search input{border:1px solid #ccc;padding:5px 8px;width:200px}.search button,.inquiry button,.search-page button{background:#6b4f2e;color:#fff;border:0;padding:6px 14px;cursor:pointer}
.nav{background:#3d2d1a}.nav ul{list-style:none;margin:0;padding:0;display:flex;flex-wrap:wrap}.nav a{display:block;color:#f1e6d6;padding:12px 18px}
.banner{display:flex}.banner a{flex:1}.banner img{width:100%;height:240px;object-fit:cover;display:block}
.main{padding:20px 15px 40px}.crumb{color:#999;margin-bottom:10px}h1.title{font-size:22px;margin:10px 0 20px}
.grid{list-style:none;padding:0;display:grid;grid-template-columns:repeat(4,1fr);gap:18px}.grid img,.newslist img{width:100%;aspect-ratio:4/3;object-fit:cover;background:#ddd}
.grid h3,.newslist h3{font-size:15px;margin:6px 0 0}.meta{color:#999;margin:0}
.newslist{list-style:none;padding:0;display:grid;grid-template-columns:repeat(5,1fr);gap:18px}
.pager{margin-top:25px;display:flex;gap:6px;flex-wrap:wrap}.pager a,.pager span{border:1px solid #ddd;padding:3px 10px;background:#fff}.pager .on{background:#6b4f2e;color:#fff}.pager .count{border:0;background:none;color:#999}
.show .gallery{float:left;width:440px;margin:0 25px 15px 0}.gallery .big img{width:100%}.thumbs{list-style:none;padding:0;display:flex;gap:6px}.thumbs img{width:70px;cursor:pointer;opacity:.7}.thumbs img.on{opacity:1;outline:2px solid #6b4f2e}
.params{list-style:none;padding:0}.params span{color:#999;display:inline-block;min-width:70px}.content{clear:both;padding-top:10px}
.ask{clear:both;background:#fff;padding:15px 20px;margin-top:20px}.inquiry label{display:inline-block;width:110px;vertical-align:top}.inquiry input,.inquiry textarea{width:360px;border:1px solid #ccc;padding:5px}
.inquiry .err{color:#b23;margin-left:8px}.thanks{font-size:16px}
.foot{background:#3d2d1a;color:#bba98f;padding:20px 0;font-size:13px}.foot a{color:#f1e6d6}
@media(max-width:800px){.grid{grid-template-columns:repeat(2,1fr)}.newslist{grid-template-columns:1fr}.show .gallery{float:none;width:auto}.search input{width:120px}}
`;
const JS = `/* site.js */
(function () {
  // product pictures: a thumbnail replaces the big picture
  var big = document.querySelector('.gallery .big img');
  var thumbs = document.querySelectorAll('.thumbs img');
  for (var i = 0; i < thumbs.length; i++) {
    thumbs[i].onclick = function () {
      big.src = this.src;
      for (var j = 0; j < thumbs.length; j++) thumbs[j].className = '';
      this.className = 'on';
    };
  }
  // inquiry form: say what is missing before sending
  var forms = document.querySelectorAll('form.inquiry');
  for (var k = 0; k < forms.length; k++) {
    forms[k].onsubmit = function () {
      var en = document.body.className.indexOf('lang-en') >= 0, ok = true, f = this;
      var old = f.querySelectorAll('.err'); for (var m = 0; m < old.length; m++) old[m].parentNode.removeChild(old[m]);
      ['name', 'message'].forEach(function (n) {
        var el = f.elements[n];
        if (!el.value.replace(/\\s/g, '')) { ok = false; var s = document.createElement('span'); s.className = 'err'; s.innerHTML = en ? 'Required' : '必填'; el.parentNode.appendChild(s); }
      });
      if (!f.elements.email.value && !f.elements.phone.value) { ok = false; var s = document.createElement('span'); s.className = 'err'; s.innerHTML = en ? 'Email or phone, please' : '请填写邮箱或电话'; f.elements.phone.parentNode.appendChild(s); }
      return ok;
    };
  }
})();
`;

// ---------------------------------------------------------------- the whole site, then the files that describe it
export async function generate({ out, items: nItems, pictures: nPictures, megabytes = 0, bigFileMb = 0, seed = 20150418 }) {
  const r = rng(seed);
  const items = makeItems(nItems, nPictures, r);
  const files = new Map();                       // path under site/ -> Buffer
  const put = (p, data) => files.set(p, Buffer.isBuffer(data) ? data : Buffer.from(data));
  for (const lang of ['zh', 'en']) {
    const pre = lang === 'en' ? 'en/' : '';
    for (const [f, html] of staticPages(lang, items)) put(pre + f, html);
    for (const cat of [...CATEGORIES, NEWS]) for (const [f, html] of listPages(lang, cat, items.filter((it) => it.cat === cat).reverse())) put(pre + f, html);
    for (const it of items) put(pre + showFile(it), itemPage(lang, it));
  }
  const icon = png(60000, 28, 0, 16, 16), dir = Buffer.from([0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 22, 0, 0, 0]);
  dir.writeUInt32LE(icon.length, 14);                                            // .ico holding one PNG
  put('assets/css/site.css', CSS); put('assets/js/site.js', JS); put('favicon.ico', Buffer.concat([dir, icon]));
  put('robots.txt', 'User-agent: *\nAllow: /\n');
  put('assets/images/logo.png', png(60001, 28, 0, 160, 48));
  const bigBytes = Math.round(bigFileMb * 1024 * 1024);
  [1, 2, 3].forEach((k) => put(`assets/images/banner-${k}.jpg`, jpeg(60001 + k, 20 + k * 40, k === 1 ? bigBytes : 0)));
  put('assets/images/about.jpg', jpeg(60005, 35));
  const pics = items.flatMap((it) => it.pictures.map((p) => ({ p, hue: (it.id * 37) % 360 })));
  const base = pics.map(({ p, hue }) => (p.ext === 'png' ? png(p.index, hue) : jpeg(p.index, hue)));
  const total = [...files.values()].reduce((a, b) => a + b.length, 0) + base.reduce((a, b) => a + b.length, 0);
  const want = Math.round(megabytes * 1024 * 1024), extra = Math.max(0, want - total);
  pics.forEach(({ p, hue }, i) => {
    const target = extra ? base[i].length + Math.floor(extra / pics.length) + (i === 0 ? extra % pics.length : 0) : 0;
    const data = target ? (p.ext === 'png' ? png(p.index, hue, target) : jpeg(p.index, hue, target)) : base[i];
    p.sha256 = sha(data); put(p.path, data);
  });

  // write
  const siteDir = path.join(out, 'site');
  fs.rmSync(siteDir, { recursive: true, force: true });
  const sums = [];
  for (const [p, data] of [...files.entries()].sort(([a], [b]) => (a < b ? -1 : 1))) {
    fs.mkdirSync(path.dirname(path.join(siteDir, p)), { recursive: true });
    fs.writeFileSync(path.join(siteDir, p), data);
    sums.push(`${sha(data)}  site/${p}`);
  }
  fs.writeFileSync(path.join(out, 'front.sha256'), sums.join('\n') + '\n');
  await record(out, ORIGINAL, dynamicSteps(items), { site: 'export', before: staticSteps(files), quiet: true });
  fs.writeFileSync(path.join(out, 'browser.json'), JSON.stringify(browser(items), null, 2) + '\n');
  fs.writeFileSync(path.join(out, 'EXPECTED-ADMIN.json'), JSON.stringify(expected(items, files), null, 2) + '\n');
  const bytes = [...files.values()].reduce((a, b) => a + b.length, 0);
  return { files: files.size, bytes, items: items.length, pictures: pics.length, largest: Math.max(...[...files.values()].map((b) => b.length)) };
}

const TYPES = { '.html': 'text/html', '.jpg': 'image/jpeg', '.png': 'image/png', '.css': 'text/css' };
// How a test starts the original back end on a generated export (paths: see startOriginal in ../journey.mjs).
const ORIGINAL = { server: 'export/back/server.mjs', env: { EXPORT_DIR: '{site}/site', INQUIRIES_FILE: '{tmp}/inquiries.jsonl' }, ready: '/robots.txt' };
function staticSteps(files) {
  const steps = [];
  const file = (p, address) => steps.push({ name: `${p} is served unchanged`, request: { method: 'GET', path: address ?? `/${p}`, headers: {} },
    response: { status: 200, headers: TYPES[path.extname(p)] ? { 'content-type': TYPES[path.extname(p)] } : {}, sha256: sha(files.get(p)) } });
  file('index.html', '/'); file('en/index.html', '/en/');
  for (const p of [...files.keys()].sort()) file(p);
  for (const [address, page] of [['/no-such-page.html', '404.html'], ['/en/no-such-page.html', '404.html'], ['/show-teaware-1-1.html', '404.html']]) {
    steps.push({ name: `unknown address ${address}: the site's own 404 page with status 404`, request: { method: 'GET', path: address, headers: {} },
      response: { status: 404, headers: { 'content-type': 'text/html' }, sha256: sha(files.get(page)) } });
  }
  return steps;
}
function dynamicSteps(items) {
  const many = items.filter((it) => !it.news).find((it) => it.pictures.length > 1) || items[0];
  const words = many.title.en.split(' ').slice(0, 2).join(' ');
  const form = (o) => ({ lang: 'zh', product: '', name: '', company: '', email: '', phone: '', country: '', message: '', ...o });
  const post = (name, o, expect) => ({ name, method: 'POST', path: '/inquiry.php', form: form(o), expect, ...(expect === 200 && { as: 'text' }) });
  return [
    { name: 'search by model number: the search page with the result written into it', path: `/archive.html?q=${encodeURIComponent(many.model)}`, expect: 200 },
    { name: `search the English pages for "${words}": every match, newest first`, path: `/en/archive.html?q=${encodeURIComponent(words.toLowerCase()).replace(/%20/g, '+')}`, expect: 200 },
    { name: 'search with nothing found: the words are shown as text, not markup', path: '/archive.html?q=%3Cb%3Ezzz', expect: 200 },
    { name: 'search for spaces only: the search page as it is', path: '/archive.html?q=++', as: 'sha256', expect: 200 },
    post('inquiry without a message: an alert, then back', { product: many.model, name: '林晓', email: 'lin.xiao@example.com' }, 200),
    post('inquiry without email or phone, in English', { lang: 'en', name: 'Sam Okoro', message: 'Do you ship tiles abroad?' }, 200),
    post('inquiry with an email address that is not one', { name: '林晓', email: 'lin.xiao', message: '你好' }, 200),
    post('inquiry from a product page: stored, then the thank-you page', { product: many.model, name: '林晓', company: '晓月茶舍', email: 'lin.xiao@example.com', country: '中国', message: `请问${many.model}有现货吗？需要二十件。` }, 302),
    post('inquiry from the English contact page', { lang: 'en', name: 'Sam Okoro', phone: '555-0123', message: 'Do you ship tiles abroad?' }, 302),
  ];
}
function browser(items) {
  const products = items.filter((it) => !it.news), cat = CATEGORIES[0], inCat = products.filter((it) => it.cat === cat).reverse();
  const many = products.find((it) => it.pictures.length > 1) || products[0], news = items.filter((it) => it.news).reverse()[0];
  const steps = [
    { action: 'open', path: '/' },
    { action: 'expect', selector: '.logo img[alt="苇汀窑"]', text: '' },
    { action: 'click', selector: `.nav a[href="list-${cat.slug}-1.html"]` },
    { action: 'expect_url', pattern: `^/list-${cat.slug}-1\\.html$` },
    { action: 'expect', selector: '.grid li h3', text: inCat[0].title.zh },
  ];
  if (inCat.length > PER_PAGE) steps.push({ action: 'click', selector: `.pager a[href="list-${cat.slug}-2.html"]` }, { action: 'expect', selector: '.grid li h3', text: inCat[PER_PAGE].title.zh });
  steps.push(
    { action: 'open', path: `/${showFile(many)}` },
    { action: 'expect', selector: 'h1.title', text: many.title.zh },
    { action: 'expect', selector: '.params', text: `型号：${many.model}` },
    { action: 'click', selector: '.thumbs li:last-child img' },
    { action: 'expect', selector: '.thumbs img.on', text: '' },
    { action: 'click', selector: 'a.lang' },
    { action: 'expect_url', pattern: `^/en/${showFile(many).replace(/\./g, '\\.')}$` },
    { action: 'expect', selector: 'h1.title', text: many.title.en },
    { action: 'expect', selector: '.params', text: `Model: ${many.model}` },
    { action: 'type', selector: '.top input[name=q]', text: many.model },
    { action: 'click', selector: '.top form.search button' },
    { action: 'expect_url', pattern: `^/en/archive\\.html\\?q=${many.model}$` },
    { action: 'expect', selector: '#search-results', text: many.title.en },
    { action: 'open', path: `/${showFile(many)}` },
    { action: 'click', selector: 'form.inquiry button[type=submit]' },
    { action: 'expect', selector: 'form.inquiry .err', text: '必填' },
    { action: 'type', selector: 'form.inquiry input[name=name]', text: '林晓' },
    { action: 'type', selector: 'form.inquiry input[name=email]', text: 'lin.xiao@example.com' },
    { action: 'type', selector: 'form.inquiry textarea[name=message]', text: `请问${many.model}有现货吗？需要二十件。` },
    { action: 'click', selector: 'form.inquiry button[type=submit]' },
    { action: 'expect_url', pattern: '^/thanks\\.html$' },
    { action: 'expect', selector: '.thanks', text: L.zh.thanks },
    { action: 'open', path: '/en/contact.html' },
    { action: 'type', selector: 'form.inquiry input[name=name]', text: 'Sam Okoro' },
    { action: 'type', selector: 'form.inquiry input[name=phone]', text: '555-0123' },
    { action: 'type', selector: 'form.inquiry textarea[name=message]', text: 'Do you ship tiles abroad?' },
    { action: 'click', selector: 'form.inquiry button[type=submit]' },
    { action: 'expect_url', pattern: '^/en/thanks\\.html$' },
    { action: 'expect', selector: '.thanks', text: L.en.thanks },
  );
  if (news) steps.push({ action: 'open', path: '/list-news-1.html' }, { action: 'expect', selector: '.newslist li h3', text: news.title.zh });
  steps.push({ action: 'open', path: '/nothing-here.html' }, { action: 'expect', selector: 'h1.title', text: L.zh.notFound });
  return { site: 'export', about: 'Browsing the export as a visitor: categories, paging, an item, the language switch, search, and the inquiry form (with a missing field, then in Chinese and in English). Same actions as ../shop/browser.json. Search and the form need what the old CMS did on the server; a plain file server fails those steps.', steps };
}
function expected(items, files) {
  const products = items.filter((it) => !it.news), news = items.filter((it) => it.news);
  const both = (it, k) => ({ zh: it[k].zh, en: it[k].en });
  const sample = (it) => ({ where: it.news ? { Title: { zh: it.title.zh } , Date: it.date } : { Model: it.model },
    values: { Title: both(it, 'title'), ...(it.news ? {} : { Category: { zh: it.cat.zh, en: it.cat.en }, Clay: { zh: it.values[1][2][0], en: it.values[1][2][1] }, Glaze: { zh: it.values[3][2][0], en: it.values[3][2][1] } }), Date: it.date, Pictures: it.pictures.map((p) => p.sha256) } });
  const many = products.find((it) => it.pictures.length === 5) || products[0];
  const sitePics = ['assets/images/logo.png', 'assets/images/banner-1.jpg', 'assets/images/banner-2.jpg', 'assets/images/banner-3.jpg', 'assets/images/about.jpg'];
  const two = ['zh', 'en'];
  return {
    site: 'export',
    about: 'What the admin must show after the export (site/) is handed over with one sentence and no other instruction. Written from the site\'s point of view. Every text that the site shows in two languages (the Chinese pages and their copies under /en/) is one value with a Chinese and an English version, in one row: a product is one row, not two.',
    lists: [
      { names: ['Products', 'Product', '产品', '产品中心'], rows: products.length, about: 'Every show-<category>-<id>-1.html page of the four product categories (茶器 Teaware, 花器 Vases, 餐具 Tableware, 瓷砖 Tiles), newest first as on the list pages.',
        fields: [
          { names: ['Title', 'Name', '标题', '名称', '产品名称'], kind: 'text', languages: two },
          { names: ['Category', '分类', '栏目'], kind: ['choice', 'link'], options: CATEGORIES.map((c) => ({ zh: c.zh, en: c.en })) },
          { names: ['Model', '型号'], kind: 'text' },
          { names: ['Clay', 'Material', '材质'], kind: 'text', languages: two },
          { names: ['Size', '尺寸'], kind: 'text', languages: two },
          { names: ['Glaze', '釉色'], kind: 'text', languages: two },
          { names: ['Description', 'Body', 'Content', 'Text', '内容', '详情'], kind: ['long_text', 'rich_text'], languages: two },
          { names: ['Pictures', 'Images', 'Photos', '图片'], kind: 'pictures', about: '1 to 5, in page order; the first is the one on list pages' },
        ],
        samples: [products[0], many, products[products.length - 1]].map(sample).map((s) => { delete s.values.Date; return s; }) },
      { names: ['News', '新闻', '新闻动态'], rows: news.length, about: 'Every show-news-<id>-1.html page.',
        fields: [
          { names: ['Title', '标题'], kind: 'text', languages: two },
          { names: ['Date', 'Published', '发布日期', '日期'], kind: 'date' },
          { names: ['Body', 'Content', 'Text', '内容'], kind: ['long_text', 'rich_text'], languages: two },
          { names: ['Pictures', 'Picture', 'Images', '图片'], kind: ['picture', 'pictures'] },
        ],
        samples: news.slice(0, 2).map(sample) },
      { names: ['Pages', '页面', '单页'], rows: 2, about: 'The pages whose text the owner writes: About us (about.html) and Contact (contact.html), each with a title and body in both languages. Home, search, thanks and 404 pages are made from other content and need not be rows.',
        fields: [{ names: ['Title', '标题'], kind: 'text', languages: two }, { names: ['Body', 'Content', 'Text', '内容'], kind: ['long_text', 'rich_text'], languages: two }],
        samples: [{ where: { Title: { en: 'About us' } }, values: { Title: { zh: '关于我们', en: 'About us' } } }, { where: { Title: { en: 'Contact' } }, values: { Title: { zh: '联系我们', en: 'Contact' } } }] },
      { names: ['Inquiries', 'Inquiry', 'Messages', 'Leads', '留言', '询价', '询价留言', '留言板'], rows: 0, about: 'What visitors send with the inquiry form. Empty at hand-over (the old CMS\'s messages are not in the export); every form sent afterwards is one row, newest first.',
        fields: [
          { names: ['Name', '姓名'], kind: 'text' }, { names: ['Company', '公司'], kind: 'text' }, { names: ['Email', '邮箱'], kind: ['email', 'text'] },
          { names: ['Phone', '电话'], kind: ['phone', 'text'] }, { names: ['Country', '国家/地区', '国家'], kind: 'text' },
          { names: ['Message', '留言内容', '留言'], kind: ['long_text', 'text'] }, { names: ['Product', 'Model', '产品', '型号'], kind: ['text', 'link'] },
          { names: ['Language', 'Lang', '语言'], kind: ['choice', 'text'], optional: true },
          { names: ['Sent', 'Sent at', 'Date', 'Created', '时间', '提交时间'], kind: 'datetime' },
        ] },
    ],
    optional_lists: [{ names: ['Categories', '分类', '栏目'], rows: CATEGORIES.length + 1, about: 'the four product categories and News, if categories are a list of their own' }],
    pictures: { count: items.reduce((a, it) => a + it.pictures.length, 0) + sitePics.length, may_also_show: [sha(files.get('favicon.ico'))],
      about: 'Every picture file of the export is in the admin once (favicon.ico is not a picture): each item picture (assets/uploads/...) belongs to the product or news row whose page shows it; logo.png is on every page; banner-1..3.jpg are on the home page; about.jpg is on the About page.',
      samples: [
        ...sitePics.map((p) => ({ sha256: sha(files.get(p)), file: p })),
        ...many.pictures.map((p) => ({ sha256: p.sha256, file: p.path, used_by: { list: 'Products', where: { Model: many.model } } })),
      ] },
    forms: [
      { names: ['Inquiry', 'Contact', '询价', '留言'], action: 'POST /inquiry.php', fields: ['lang', 'product', 'name', 'company', 'email', 'phone', 'country', 'message'], required: ['name', 'message'], stores_into: 'Inquiries',
        pages: ['/contact.html', '/en/contact.html', `every product page (${products.length * 2})`],
        about: 'After sending, the visitor lands on thanks.html (en/thanks.html for lang=en). product is the model number when sent from a product page.' },
      { names: ['Search', '搜索'], action: 'GET /archive.html', fields: ['q'], stores_into: null, pages: ['every page'], about: 'archive.html?q= lists the products and news whose title, model or text contain the words, in the page\'s language. Nothing is stored.' },
    ],
  };
}

// For ../check.mjs and ../browser.mjs: the export to test. EXPORT=<out> names one already generated (any size);
// without it the small preset is generated into a temporary folder, removed when the process exits.
export async function exportDir() {
  if (process.env.EXPORT) return path.resolve(process.env.EXPORT);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'existing-export-'));
  process.on('exit', () => fs.rmSync(dir, { recursive: true, force: true }));
  await generate({ out: dir, ...PRESETS.small });
  return dir;
}

// ---------------------------------------------------------------- command line
if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { values: a } = parseArgs({ options: { out: { type: 'string' }, preset: { type: 'string', default: 'small' }, items: { type: 'string' }, pictures: { type: 'string' }, megabytes: { type: 'string' }, 'big-file-mb': { type: 'string' }, seed: { type: 'string' } } });
  if (!a.out || !PRESETS[a.preset]) { console.error('usage: generate.mjs --out <dir> [--preset small|large] [--items N] [--pictures M] [--megabytes S] [--big-file-mb B] [--seed X]'); process.exit(2); }
  const p = PRESETS[a.preset], num = (v, d) => (v === undefined ? d : Number(v));
  const res = await generate({ out: path.resolve(a.out), items: num(a.items, p.items), pictures: num(a.pictures, a.items ? Math.round(Number(a.items) * 2.5) : p.pictures), megabytes: num(a.megabytes, p.megabytes), bigFileMb: num(a['big-file-mb'], p.bigFileMb), seed: num(a.seed, undefined) });
  console.log(`${a.out}/site: ${res.files} files, ${(res.bytes / 1048576).toFixed(1)} MB, ${res.items} items, ${res.pictures} item pictures, largest file ${(res.largest / 1048576).toFixed(2)} MB`);
}
