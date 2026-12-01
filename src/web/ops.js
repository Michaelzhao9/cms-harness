// The operations page: asks /admin/ops/data every three seconds and draws what comes back. Everything it shows
// from a request (an address, a path, what a client calls itself) is set as text, never as markup: those are
// an attacker's words.
const root = document.querySelector('[data-ops]');
if (root) start();

function start() {
  const en = document.documentElement.lang === 'en';
  const tr = (zh, e) => (en ? e : zh);
  const $ = (sel) => root.querySelector(sel);
  const set = (name, text) => { const node = $(`[data-v="${name}"]`); if (node && node.textContent !== text) node.textContent = text; };
  const csrf = root.dataset.csrf;
  const SVG = 'http://www.w3.org/2000/svg';

  /** An element with its class, text and children. */
  const el = (tag, cls, text, kids) => {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text != null) node.textContent = text;
    for (const kid of kids || []) if (kid) node.append(kid);
    return node;
  };
  /** The same element with its whole text as its title: for a line that may be cut with an ellipsis. */
  const named = (node) => {
    node.title = node.textContent;
    return node;
  };
  const shape = (tag, attrs) => {
    const node = document.createElementNS(SVG, tag);
    for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
    return node;
  };

  const num = (n) => (n == null ? '–' : Number(n).toLocaleString('en-US'));
  const two = (n) => String(n).padStart(2, '0');
  const bytes = (n) => {
    if (n == null) return '–';
    const units = ['B', 'KB', 'MB', 'GB', 'TB'];
    let i = 0;
    while (n >= 1024 && i < units.length - 1) { n /= 1024; i++; }
    return `${i === 0 || n >= 100 ? Math.round(n) : n.toFixed(1)} ${units[i]}`;
  };
  /** Seconds as `3d 04:12:55`. */
  const span = (s) => {
    const d = Math.floor(s / 86400), h = Math.floor(s % 86400 / 3600), m = Math.floor(s % 3600 / 60);
    return `${d ? `${d}d ` : ''}${two(h)}:${two(m)}:${two(s % 60)}`;
  };
  /** Seconds to go, short: `42:10`, `5h 12m`. */
  const left = (s) => (s >= 3600 ? `${Math.floor(s / 3600)}h ${two(Math.floor(s % 3600 / 60))}m` : `${two(Math.floor(s / 60))}:${two(s % 60)}`);
  /** A time the database wrote (UTC), on this clock: today's as the hour, older ones with their day. */
  const clock = (utc) => {
    const at = new Date(`${String(utc).replace(' ', 'T')}Z`);
    if (Number.isNaN(at.getTime())) return String(utc);
    const time = `${two(at.getHours())}:${two(at.getMinutes())}:${two(at.getSeconds())}`;
    return at.toDateString() === new Date().toDateString() ? time : `${two(at.getMonth() + 1)}-${two(at.getDate())} ${time}`;
  };

  const KINDS = {
    limited: tr('限流', 'Rate limit'), challenge: tr('验证', 'Challenge'), attack: tr('攻击特征', 'Attack pattern'), probe: tr('漏洞扫描', 'Scanner probe'),
    trap: tr('踩中陷阱', 'Trap link'), ai: tr('AI 采集', 'AI crawler'), tool: tr('脚本工具', 'Script tool'), listed: tr('名单上的', 'Block list'),
    out: tr('封禁期间', 'While shut out'), flood: tr('请求过量', 'Flood'), scan: tr('乱撞地址', 'Address guessing'), login: tr('登录失败', 'Failed sign-in'),
  };
  // The kinds only something hostile does.
  const HARD = ['attack', 'probe', 'trap', 'scan', 'flood'];
  const kind = (k) => KINDS[k] || k;

  /** Draws `values` as a line over its area, in a `w` by `h` box, the tallest reaching near the top. */
  function trace(svg, values, w, h, extra) {
    const top = Math.max(...values, 0) || 1;
    const step = w / Math.max(values.length - 1, 1);
    const pts = values.map((v, i) => `${(i * step).toFixed(1)},${(h - 1.5 - (v / top) * (h - 6)).toFixed(1)}`).join(' ');
    svg.replaceChildren(shape('polygon', { class: 'area', points: `0,${h} ${pts} ${w},${h}` }), ...(extra || []), shape('polyline', { class: 'oline', points: pts }));
  }

  /** The ten minutes: requests as a line, what was stopped and what failed as bars on the same scale. */
  function chart(series) {
    const svg = $('[data-chart]');
    const [w, h] = [1200, 220];
    const top = Math.max(...series.n, ...series.stopped, 0) || 1;
    const slot = w / series.n.length;
    const bars = [];
    series.stopped.forEach((v, i) => { if (v) bars.push(shape('rect', { class: 'ostop', x: (i * slot + 2).toFixed(1), width: (slot - 4).toFixed(1), y: (h - (v / top) * (h - 8)).toFixed(1), height: ((v / top) * (h - 8)).toFixed(1), rx: 1.5 })); });
    series.failed.forEach((v, i) => { if (v) bars.push(shape('rect', { class: 'fail', x: (i * slot + 3.5).toFixed(1), width: (slot - 7).toFixed(1), y: (h - (v / top) * (h - 8)).toFixed(1), height: ((v / top) * (h - 8)).toFixed(1), rx: 1 })); });
    const scale = series.n.map((v) => (v / top) * top);
    const step = w / Math.max(scale.length - 1, 1);
    const pts = scale.map((v, i) => `${(i * step).toFixed(1)},${(h - 1.5 - (v / top) * (h - 8)).toFixed(1)}`).join(' ');
    svg.replaceChildren(shape('polygon', { class: 'area', points: `0,${h} ${pts} ${w},${h}` }), ...bars, shape('polyline', { class: 'oline', points: pts }));
    $('[data-ymax]').textContent = `${num(top)} ${tr('次 / 5 秒', 'per 5 s')}`;
  }

  /** Fills a meter and marks it when nearly full. */
  function meter(name, used, of) {
    const bar = $(`[data-m="${name}"]`);
    if (!bar) return;
    const share = of ? Math.min(used / of, 1) : 0;
    bar.style.transform = `scaleX(${share.toFixed(3)})`;
    bar.classList.toggle('high', share > 0.9);
    bar.parentElement.hidden = !of;
  }

  // A list is built again only when what it shows changed: a button is not taken from under a finger.
  const drawn = {};
  function list(name, value, build) {
    const text = JSON.stringify(value);
    if (drawn[name] === text) return;
    drawn[name] = text;
    const box = $(`[data-${name}]`);
    const rows = build();
    if (rows.length) box.replaceChildren(...rows);
    else if (!box.dataset.empty) box.dataset.empty = '1';
    else box.replaceChildren(empty[name].cloneNode(true));
  }
  // What each list says when it has nothing, as the page came.
  const empty = {};
  for (const name of ['ends', 'stops', 'out', 'offenders', 'listed', 'events']) {
    const box = $(`[data-${name}]`);
    // An admin with surfaces of their own is given the surfaces' table alone.
    if (!box) continue;
    empty[name] = box.firstElementChild.cloneNode(true);
    box.dataset.empty = '1';
  }

  /** A one-button form that puts `client` on the block list (`on`) or takes it off. */
  function act(client, on, label) {
    const form = el('form', 'inline');
    form.method = 'post';
    form.action = '/admin/ops/block';
    for (const [k, v] of [['csrf', csrf], ['client', client], ['on', on ? '1' : '0'], ['note', '']]) {
      const input = el('input');
      [input.type, input.name, input.value] = ['hidden', k, v];
      form.append(input);
    }
    const button = el('button', `act${on ? ' danger' : ''}`, label);
    button.type = 'submit';
    form.append(button);
    return form;
  }

  function draw(d) {
    // `whole`: the page of an admin of the whole environment. One with surfaces of their own is sent their
    // surfaces' rows and nothing of the server.
    const m = d.minute, mc = d.machine, sv = d.server, sh = d.shield, whole = !!sv;
    // The strip.
    const down = d.ends.some((e) => e.state === 'down');
    const state = down ? ['down', tr('有端在出错', 'A surface is failing')]
      : d.ends.some((e) => e.state === 'uneasy') || (whole && m.failed) ? ['uneasy', tr('有请求出错', 'Some requests failed')]
      : whole && sh.surge ? ['uneasy', tr('流量激增，正在验证访客', 'Surge: visitors are being checked')]
      : ['ok', tr('运行正常', 'Running normally')];
    $('[data-led]').className = `led ${state[0]}`;
    $('[data-state]').textContent = state[1];
    if (whole) readings(d);
    surfaces(d);
    if (whole) server(d);
  }

  function readings(d) {
    const m = d.minute, mc = d.machine;
    $('[data-uptime]').textContent = span(d.uptime);
    $('[data-build]').textContent = `v${mc.version} · ${mc.os}/${mc.arch} · PID ${mc.pid}`;

    // The six readings.
    const rps = m.n / 60;
    set('rps', rps >= 100 ? String(Math.round(rps)) : rps.toFixed(1));
    set('rps-sub', `${tr('1 分钟', '1 min')} ${num(m.n)} · ${bytes(m.bytes)}`);
    set('p95', m.n ? String(m.p95) : '–');
    set('p95-sub', m.n ? `${tr('一半', 'half')} ≤ ${m.p50} · 99% ≤ ${m.p99}` : tr('这一分钟没有请求', 'no requests this minute'));
    set('failed', (m.n ? (m.failed / m.n) * 100 : 0).toFixed(1));
    set('failed-sub', `${num(m.failed)} ${tr('次出错', 'failed')} · ${num(m.refused)} ${tr('次拒绝', 'refused')}`);
    $('[data-v="failed"]').closest('.tile').classList.toggle('hot', m.failed > 0);
    set('stopped', num(m.stopped));
    set('stopped-sub', `${tr('启动以来', 'since start')} ${num(d.total.stopped)}`);
    set('cpu', Number(mc.cpu).toFixed(1));
    set('cpu-sub', `${mc.cores} ${tr('核', 'cores')}${mc.load ? ` · ${tr('负载', 'load')} ${mc.load[0].toFixed(2)}` : ''}`);
    const mb = (mc.rss || 0) / 1048576;
    set('rss', mc.rss == null ? '–' : mb >= 1024 ? (mb / 1024).toFixed(2) : String(Math.round(mb)));
    set('rss-unit', mb >= 1024 ? 'GB' : 'MB');
    set('rss-sub', mc.memory ? `${tr('这台机器共', 'of')} ${bytes(mc.memory)}` : tr('本程序占用', 'this process'));
    for (const svg of root.querySelectorAll('[data-spark]')) trace(svg, d.series[svg.dataset.spark], 120, 32);
    chart(d.series);
  }

  function surfaces(d) {
    // Each surface, then the back office and the API. The rows are built again only when the surfaces or a lamp
    // changed; between those, their numbers are written into the rows that are there, so a lamp that breathes is
    // not started over every three seconds.
    list('ends', d.ends.map((e) => [e.name, e.state, e.title, e.url]), () => d.ends.map((e) => {
      const sys = e.name === 'admin' || e.name === 'api';
      const title = e.name === 'admin' ? tr('后台', 'Back office') : e.name === 'api' ? tr('接口', 'API') : e.name === '' ? (e.title || tr('网站', 'Site')) : (e.title || e.name);
      // Of a system other than the one an environment starts with: its name goes in front.
      const where = e.name === 'admin' ? '/admin' : e.name === 'api' ? '/api · /mcp' : (e.system && e.system !== 'site' ? `${e.system} · ` : '') + (e.url || `/${e.name}/`);
      const lamp = el('span', `led ${e.state}`);
      lamp.title = { ok: tr('正常', 'Normal'), uneasy: tr('有请求出错', 'Some requests failed'), down: tr('多数请求在出错', 'Most requests are failing'), idle: tr('10 分钟内没有请求', 'No requests in 10 minutes') }[e.state];
      return el('tr', sys ? 'sys' : '', null, [
        el('td', '', null, [el('div', 'owho', null, [lamp, el('span', '', null, [named(el('b', '', title)), named(el('small', '', where))])])]),
        el('td', 'onum'),
        el('td', 'onum'),
        el('td', 'onum'),
        el('td', '', null, [shape('svg', { class: 'omini', viewBox: '0 0 120 32', preserveAspectRatio: 'none', 'aria-hidden': 'true' })]),
        el('td', 'onum'),
      ]);
    }));
    d.ends.forEach((e, i) => {
      const cells = $('[data-ends]').children[i]?.children;
      if (!cells || cells.length < 6) return;
      const put = (cell, text) => { if (cell.textContent !== text) cell.textContent = text; };
      put(cells[1], num(e.minute.n));
      put(cells[2], num(e.minute.failed));
      cells[2].classList.toggle('bad', !!e.minute.failed);
      put(cells[3], e.minute.n ? String(e.minute.ms) : '–');
      trace(cells[4].firstElementChild, e.n, 120, 32);
      put(cells[5], e.name === 'admin' || e.name === 'api' ? '–' : num(e.people));
    });
  }

  function server(d) {
    const mc = d.machine, sv = d.server, sh = d.shield;
    // The server.
    set('host', sv.origin);
    set('connections', num(sv.connections));
    set('database', `${sv.database}${sv.database_bytes != null ? ` · ${bytes(sv.database_bytes)}` : ''}`);
    set('readers', sv.readers.most ? `${sv.readers.busy} / ${sv.readers.most} ${tr('在用', 'busy')}` : tr('和写连接共用', 'shared with the writer'));
    meter('readers', sv.readers.busy, sv.readers.most);
    set('memory', mc.rss == null ? '–' : mc.memory ? `${bytes(mc.rss)} / ${bytes(mc.memory)}` : bytes(mc.rss));
    meter('memory', mc.rss || 0, mc.memory);
    set('disk', mc.disk ? `${bytes(mc.disk - mc.disk_free)} / ${bytes(mc.disk)}` : '–');
    meter('disk', mc.disk ? mc.disk - mc.disk_free : 0, mc.disk);
    set('data', bytes(mc.data));
    set('cache', bytes(sv.cache_bytes));
    set('load', mc.load ? mc.load.map((x) => x.toFixed(2)).join(' / ') : '–');
    const began = new Date(d.started * 1000);
    set('started', `${began.getFullYear()}-${two(began.getMonth() + 1)}-${two(began.getDate())} ${two(began.getHours())}:${two(began.getMinutes())}`);
    set('total', `${num(d.total.n)} ${tr('次请求', 'requests')} · ${bytes(d.total.bytes)}`);

    // The shield.
    const mode = { standard: tr('标准', 'Standard'), strict: tr('严格', 'Strict'), off: tr('关闭', 'Off') }[sh.mode] || sh.mode;
    set('shield-sum', `${mode} · ${tr('每个地址每分钟', 'each address a minute:')} ${sh.per_minute} ${tr('次请求', 'requests')}, ${sh.pages_per_minute} ${tr('个页面', 'pages')} · ${tr('正在计数', 'counting')} ${num(sh.clients)} ${tr('个地址', 'addresses')}`);
    set('out-count', sh.out_count ? `${num(sh.out_count)} ${tr('个地址', 'addresses')}` : '');
    const stops = Object.entries(d.stops).sort((a, b) => b[1] - a[1]);
    list('stops', stops, () => stops.map(([k, n]) => {
      const fill = el('i');
      fill.style.width = `${Math.max((n / stops[0][1]) * 100, 2).toFixed(1)}%`;
      return el('li', '', null, [el('span', '', kind(k)), el('span', 'obar', null, [fill]), el('b', '', num(n))]);
    }));
    const listed = (client) => sh.blocked.includes(client);
    // Seconds to go count down between readings without the list being built again.
    list('out', sh.out.map((o) => [o.client, o.times, listed(o.client)]), () => sh.out.map((o) => {
      const row = el('li', '', null, [el('span', 'omono', o.client), el('span', 'ogrow', `${tr('第', 'time')} ${o.times} ${tr('次', '')}`.trim()), el('span', 'left'),
        listed(o.client) ? el('span', 'listed', tr('已在名单', 'On the list')) : act(o.client, true, tr('永久封禁', 'Block for good'))]);
      row.dataset.client = o.client;
      return row;
    }));
    for (const o of sh.out) {
      const row = [...$('[data-out]').children].find((r) => r.dataset.client === o.client);
      if (row) row.querySelector('.left').textContent = left(o.left);
    }
    list('offenders', [sh.offenders, sh.blocked], () => sh.offenders.map((o) => el('tr', '', null, [
      el('td', 'omono', o.client),
      el('td', 'onum', num(o.n)),
      el('td', '', null, Object.entries(o.kinds).sort((a, b) => b[1] - a[1]).map(([k, n]) => el('span', `owhy${HARD.includes(k) ? ' hard' : ''}`, kind(k), [el('b', '', num(n))]))),
      el('td', 'omono', clock(o.last)),
      el('td', 'onum', null, [listed(o.client) ? el('span', 'listed', tr('已在名单', 'On the list')) : act(o.client, true, tr('封禁', 'Block'))]),
    ])));
    list('listed', sh.listed, () => sh.listed.map((b) => el('li', '', null, [el('span', 'omono', b.client), el('span', 'ogrow', `${clock(b.at)} · ${b.note}`), act(b.client, false, tr('解封', 'Unblock'))])));
    list('events', sh.events, () => sh.events.map((e) => {
      const [path, ua] = [el('td', 'path', e.path), el('td', 'ua', e.ua || tr('没有说', 'not given'))];
      [path.title, ua.title] = [e.path, e.ua];
      return el('tr', '', null, [el('td', 'omono', clock(e.at)), el('td', 'omono', e.client), el('td', '', null, [el('span', `owhy${HARD.includes(e.kind) ? ' hard' : ''}`, kind(e.kind))]), path, ua]);
    }));
  }

  let timer;
  async function tick() {
    clearTimeout(timer);
    if (document.hidden) return;
    try {
      const res = await fetch('/admin/ops/data', { headers: { accept: 'application/json' }, cache: 'no-store' });
      if (!res.ok || res.redirected) throw new Error(String(res.status));
      draw(await res.json());
    } catch (err) {
      $('[data-led]').className = 'led idle';
      $('[data-state]').textContent = tr('读不到数据，稍后再试', 'No data, trying again');
    }
    timer = setTimeout(tick, 3000);
  }
  document.addEventListener('visibilitychange', tick);
  tick();
}
