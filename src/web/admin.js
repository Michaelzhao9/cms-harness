// cms-harness admin: the one script the admin loads. Every page works without it; this only enhances:
// the chat (sending without a reload, the event stream, sizes, toasts), the site preview (history, change
// numbers, pick mode) and forms that show their buttons once something changed. Plain ES2020, no build step.
// The page's language (settings → Language / Language): Chinese text, or the English beside it.
const tr = (zh, en) => (document.documentElement.lang === 'en' ? en : zh);

const $ = (sel, root = document) => root.querySelector(sel);
const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];
document.documentElement.classList.add('js');

// Every write says which system its page shows (`?system=`): another tab may have switched the back office since,
// and a save here must still land in the system this page is of.
const SYSTEM = document.body.dataset.system || '';
const withSystem = (u) => {
  if (!SYSTEM) return u;
  try {
    const x = new URL(u, location.href);
    if (x.origin !== location.origin || !x.pathname.startsWith('/admin') || x.searchParams.has('system')) return u;
    x.searchParams.set('system', SYSTEM);
    return x.pathname + x.search + x.hash;
  } catch (e) { return u; }
};
{
  const realFetch = window.fetch.bind(window);
  window.fetch = (input, init) => (typeof input === 'string' && init && init.method && init.method !== 'GET' ? realFetch(withSystem(input), init) : realFetch(input, init));
  document.addEventListener('submit', (e) => {
    const f = e.target;
    if (!(f instanceof HTMLFormElement)) return;
    const by = e.submitter && e.submitter.hasAttribute('formaction') ? e.submitter : null;
    if (((by && by.getAttribute('formmethod')) || f.method || '').toLowerCase() !== 'post') return;
    if (by) by.setAttribute('formaction', withSystem(by.getAttribute('formaction')));
    else f.setAttribute('action', withSystem(f.getAttribute('action') || location.pathname + location.search));
  }, true);
}

const shell = $('.shell');
const chat = $('[data-chat]');
const csrf = $('input[name=csrf]')?.value || '';

/** Posts a form body from the script: 204 or a plain-text error. */
async function send(url, body) {
  const res = await fetch(url, { method: 'POST', body, headers: { 'x-hc-fetch': '1' }, credentials: 'same-origin' });
  if (!res.ok) throw new Error((await res.text()) || tr(`出错了（${res.status}）`, `Something went wrong (${res.status})`));
}

/** Shows the times under `root` (kept in UTC) in the reader's own zone. */
function localTimes(root) {
  for (const t of root.querySelectorAll('time[data-utc]')) {
    const d = new Date(t.getAttribute('datetime'));
    if (!Number.isNaN(d.getTime())) t.textContent = d.toLocaleString(document.documentElement.lang === 'en' ? 'en' : 'zh-CN', { dateStyle: 'medium', timeStyle: 'short' });
  }
}

function form(fields) {
  const body = new URLSearchParams({ csrf });
  for (const [k, v] of Object.entries(fields)) body.set(k, v);
  return body;
}

// ---------- the chat ----------

const log = $('[data-log]');
const composer = $('[data-composer]');
const ask = $('[data-ask]');
const ctxInput = $('[data-ctx]');
const chipsBox = $('[data-chips]');
const errorBox = $('[data-chat-error]');
const baseTitle = document.title;
let running = shell?.classList.contains('busy') || false;
let picked = [];
let asked = false;

// The chat's size as it was asked for. The class on the shell follows it inside a transition, a frame later, so
// what comes right after a change (opening the conversation, putting the cursor in the box) asks this.
let chatMode = ['docked', 'floating', 'mini'].find((m) => shell?.classList.contains(`chat-${m}`)) || 'docked';

function mode() {
  return chatMode;
}

/** Runs `change` as an animated transition where the browser can (the old and new layouts morph into each
 * other), else at once. Nothing moves for people who asked for less motion. `kind` marks the page while it runs
 * (`vt-chat`: the chat is changing size; `vt-width`: the preview is changing width), for what admin.css moves only then. */
let moving = null;
function animate(change, kind) {
  if (!document.startViewTransition || calm()) return change();
  const root = document.documentElement;
  root.classList.remove('vt-nav', 'vt-chat', 'vt-width');
  if (kind) root.classList.add(kind);
  const t = (moving = document.startViewTransition(change));
  // One that is cut short by the next (two quick presses) ends at once: that is its promise turned down.
  t.ready.catch(() => {});
  return t.finished.catch(() => {}).finally(() => { if (moving === t) root.classList.remove('vt-nav', 'vt-chat', 'vt-width'); });
}

/** Whether the person asked their system for less motion. */
function calm() {
  return !!window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
}

/** The curve everything here arrives, leaves and answers with: `--ease` of admin.css, read once. */
let easeCurve;
function easeOut() {
  if (!easeCurve) easeCurve = getComputedStyle(document.documentElement).getPropertyValue('--ease').trim() || 'ease-out';
  return easeCurve;
}

/** Runs `fn` for the keyboard: nothing eases, the result is there at once. The page is marked `keys` until the
 * frame after next, and admin.css switches its entrances and exits off under that mark. */
function atOnce(fn) {
  const root = document.documentElement;
  root.classList.add('keys');
  fn();
  requestAnimationFrame(() => requestAnimationFrame(() => root.classList.remove('keys')));
}

/** Takes a note off the screen the way it came: it sinks back down and fades, from wherever it is at that moment
 * (one that is still arriving turns round where it is), and then the notes above it slide down into the room it
 * left. Nothing is squeezed. For people who asked for less motion it only fades, and the others step down. */
function dismiss(t) {
  if (!t.isConnected || t.dataset.leaving) return;
  if (!t.animate) return t.remove();
  t.dataset.leaving = '1';
  const quiet = calm();
  // Where it is now is read before its arriving is stopped, so that stopping it moves nothing.
  const { opacity, translate, transform } = getComputedStyle(t);
  const [x = '0px', y = '0px'] = translate === 'none' ? [] : translate.split(' ');
  t.getAnimations().forEach((a) => a.cancel());
  const gone = () => {
    if (!t.isConnected) return;
    const rest = [...t.parentElement.children].filter((el) => el !== t);
    const tops = rest.map((el) => el.getBoundingClientRect().top);
    t.remove();
    if (quiet) return;
    const move = getComputedStyle(document.documentElement).getPropertyValue('--ease-move').trim() || 'ease-in-out';
    rest.forEach((el, k) => {
      const dy = tops[k] - el.getBoundingClientRect().top;
      // Added to whatever else moves it, so a note that is itself arriving or leaving is not thrown off.
      if (Math.abs(dy) > 0.5) el.animate([{ translate: `0 ${dy}px` }, { translate: '0 0' }], { duration: 200, easing: move, composite: 'add' });
    });
  };
  t.animate(
    [
      { opacity, translate, transform },
      { opacity: 0, translate: quiet ? translate : `${x} calc(${y} + 10px)`, transform },
    ],
    { duration: quiet ? 120 : 160, easing: quiet ? 'ease' : easeOut(), fill: 'forwards' },
  ).finished.then(gone, gone);
}

function setMode(m, focus, still) {
  if (!shell || chatMode === m) return;
  chatMode = m;
  const change = () => {
    shell.classList.remove('chat-docked', 'chat-floating', 'chat-mini');
    shell.classList.add(`chat-${chatMode}`);
  };
  // (`still`: asked for from the keyboard, so it does not morph.)
  if (still) change();
  else animate(change, 'vt-chat');
  // On a page where the conversation steps aside by itself, opening it is for now: what the admin chose is kept.
  if (!('chatAside' in shell.dataset)) send('/admin/prefs', form({ chat: m })).catch(() => {});
  if (focus && m !== 'mini') setTimeout(() => ask?.focus(), 0);
}

// The sidebar folds narrow and opens where it stands. The page is not loaded again (its preview would go blank):
// the choice is saved and, in the same request, the page comes back as the server draws it at the other width; the
// sidebar's markup is taken from it, and the two change places in one motion (admin.css, `vt-nav`). Without this
// script, or when any of it fails, the button's form posts as it always did.
document.addEventListener('submit', async (e) => {
  const f = e.target;
  const to = f.elements?.nav?.value;
  if (!shell || new URL(f.action, location.href).pathname !== '/admin/prefs' || !['collapsed', 'open'].includes(to)) return;
  e.preventDefault();
  // One fold at a time: its motion cannot be turned around half-way, so a press while it is under way waits for
  // nothing and does nothing. The button stays pressed for as long (admin.css), which says why.
  if (shell.dataset.folding) return;
  shell.dataset.folding = to;
  const forms = 'form[action^="/admin/prefs"]:has(input[name="nav"])';
  // A server that does not answer is not waited for: the form goes the old way.
  const patience = new AbortController();
  const late = setTimeout(() => patience.abort(), 4000);
  try {
    // One request: the choice is saved, and the answer is this page again as the server draws it now (a post
    // from a form is sent back to the page it came from).
    const res = await fetch('/admin/prefs', { method: 'POST', body: form({ nav: to }), credentials: 'same-origin', signal: patience.signal });
    const next = new DOMParser().parseFromString(await res.text(), 'text/html');
    const nav = next.querySelector('.nav');
    if (!res.ok || !nav || new URL(res.url).pathname !== location.pathname) throw new Error('not this page with its sidebar');
    await animate(() => {
      $('.nav').innerHTML = nav.innerHTML;
      shell.classList.toggle('collapsed', to === 'collapsed');
      // The buttons outside the sidebar say and ask for the other thing now.
      const theirs = [...next.querySelectorAll(forms)];
      $$(forms).forEach((mine, k) => { if (theirs[k] && !mine.closest('.nav')) mine.innerHTML = theirs[k].innerHTML; });
    }, 'vt-nav');
  } catch {
    f.submit();
  } finally {
    clearTimeout(late);
    delete shell.dataset.folding;
  }
});

// An upgrade under way from the nav's button: the page comes back by itself when it is over, however it went.
// While the versions change over nobody answers; that is waited through.
if ($('[data-updating]')) {
  const ask = async () => {
    try {
      const r = await fetch('/admin/upgrade/report', { headers: { accept: 'application/json' } });
      if (r.ok) {
        const now = (await r.json()).now;
        if (!now || now.failed) return location.reload();
      }
    } catch {
      /* changing over */
    }
    setTimeout(ask, 2500);
  };
  setTimeout(ask, 2500);
}

// A menu opens under its button, to the left of the button's right edge. One that would reach past the edge of
// the panel it is in (the page, the conversation) is moved back inside, and is no wider than the panel: placed
// by measuring, since where the button sits depends on how wide everything beside it is. (Measured while the
// menu is still growing out of its right corner, admin.css: its right edge is where it will be, its left edge is
// not yet, so the left is taken from the width it is laid out at.)
document.addEventListener('toggle', (e) => {
  const d = e.target;
  const pop = d.matches?.('details.menu[open]') && $(':scope > .pop', d);
  if (!pop) return;
  pop.style.translate = '';
  const box = (d.closest('.main, .chat') || document.documentElement).getBoundingClientRect();
  pop.style.maxWidth = `${Math.floor(box.width - 16)}px`;
  const { right } = pop.getBoundingClientRect();
  const r = { left: right - pop.offsetWidth, right };
  const dx = Math.max(box.left + 8 - r.left, 0) || Math.min(box.right - 8 - r.right, 0);
  if (dx) pop.style.translate = `${Math.round(dx)}px 0`;
}, true);

// A surface in the nav folds on its own (<details>); this only remembers how the admin left it. Saved on the
// click, not on `toggle`, which also fires for one that comes open with the page.
// (Heard on the page, not on each fold: the sidebar's markup is replaced when it changes width.)
document.addEventListener('click', (e) => {
  const d = e.target.closest?.('.nav details[data-end] > summary')?.parentElement;
  if (d) send('/admin/prefs', form({ end: d.dataset.end, part: d.dataset.part || '', fold: d.open ? 'closed' : 'open' })).catch(() => {});
});

// A surface that comes open with the page it holds folds open, and the one left behind folds shut, as on a click
// of its caret: the folds are put back as the last page of this tab left them before anything is painted, then
// let go. A page that was already painted (a browser that does not hold the first paint for this script) or a
// person who asked for less motion gets them as they are.
{
  const folds = $$('.nav details[data-end]');
  const key = (d) => `${d.dataset.end}/${d.dataset.part || ''}`;
  let before = null;
  try {
    before = JSON.parse(sessionStorage.getItem('hc-folds'));
    // (Folded narrow the sidebar shows no folds: what was remembered stays.)
    window.addEventListener('pagehide', () => {
      if (!shell?.classList.contains('collapsed')) sessionStorage.setItem('hc-folds', JSON.stringify($$('.nav details[data-end]').filter((d) => d.open).map(key)));
    });
  } catch { /* no storage: no memory of the last page */ }
  const still = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
  const moved = Array.isArray(before) && !still && !performance.getEntriesByType('paint').length ? folds.filter((d) => d.open !== before.includes(key(d))) : [];
  const flip = () => moved.forEach((d) => { d.open = !d.open; });
  if (moved.length) {
    flip();
    requestAnimationFrame(() => requestAnimationFrame(flip));
  }
}

function openLog(open) {
  chat?.classList.toggle('open', open && log && log.children.length > 0 && !!log.textContent.trim());
}

function showError(text) {
  if (!errorBox) return;
  errorBox.textContent = text || '';
  errorBox.hidden = !text;
}

/** Asks for notification permission once, and only after the admin did something in the chat. */
function askToNotify() {
  if (asked || !('Notification' in window) || Notification.permission !== 'default') return;
  asked = true;
  Notification.requestPermission().catch(() => {});
}

function ctxText() {
  const base = ctxInput?.value || '';
  if (!picked.length) return base;
  const items = picked.map((p, i) => `${i + 1}) ${p.selector}「${p.text}」${p.change ? `（第 ${p.change} 处改动）` : ''}`);
  return `${base}；管理员在预览里选中了 ${picked.length} 个元素（页面 ${picked[0].path}）：${items.join('；')}`;
}

function renderChips() {
  if (!chipsBox) return;
  chipsBox.replaceChildren(
    ...picked.map((p, i) => {
      const chip = document.createElement('span');
      chip.className = 'chip';
      const label = document.createElement('span');
      label.textContent = p.text ? p.text.slice(0, 24) : p.selector;
      const x = document.createElement('button');
      x.type = 'button';
      x.setAttribute('aria-label', tr('去掉这个元素', 'Remove this element'));
      x.textContent = '×';
      x.addEventListener('click', () => {
        picked.splice(i, 1);
        renderChips();
      });
      chip.append(label, x);
      return chip;
    }),
  );
  chipsBox.hidden = picked.length === 0;
}

// ---------- files for the next message ----------
// Dragged onto the chat, pasted into the box or picked with the paperclip: they wait in one list above the box,
// each on a card that is there at once. Previews are data: addresses (the admin's policy allows no blob: ones).

const fileInput = $('[data-files]');
const fileList = $('[data-file-list]');
const fileStatus = $('[data-file-status]');
const limits = { files: Number(composer?.dataset.maxFiles) || 10, file: Number(composer?.dataset.maxFile) || Infinity, total: Number(composer?.dataset.maxTotal) || Infinity };
/** The files waiting to be sent: `{ file, card, bar }`. */
let waiting = [];
let sending = false;

const sizeText = (n) => (n < 1048576 ? `${Math.ceil(n / 1024)} KB` : `${(n / 1048576).toFixed(1).replace(/\.0$/, '')} MB`);
/** Pictures the chat takes as pictures; anything else gets a label. */
const PICTURE = /^image\/(png|jpeg|gif|webp)$/;
const KINDS = { pdf: 'PDF', doc: 'DOC', docx: 'DOC', xls: 'XLS', xlsx: 'XLS', ppt: 'PPT', pptx: 'PPT', zip: 'ZIP' };

function kindOf(file) {
  const ext = (/\.([a-z0-9]{1,8})$/i.exec(file.name)?.[1] || '').toLowerCase();
  return KINDS[ext] || (ext && ext.length <= 4 ? ext.toUpperCase() : 'FILE');
}

/** Says something to a screen reader, without interrupting. */
function say(text) {
  if (fileStatus) fileStatus.textContent = text;
}

/** A card for `entry.file`: its name and size at once; a picture's thumbnail fades in when it has been read. */
function fileCard(entry) {
  const { file } = entry;
  const el = (tag, cls, text) => {
    const e = document.createElement(tag);
    e.className = cls;
    if (text) e.textContent = text;
    return e;
  };
  const card = el('li', 'fcard');
  const pic = el('span', 'pic');
  const what = el('span', 'what');
  const name = el('span', 'name', file.name);
  name.title = file.name;
  what.append(name, el('span', 'meta', sizeText(file.size)));
  const bar = el('progress', '');
  bar.max = 1;
  bar.value = 0;
  bar.hidden = true;
  bar.setAttribute('aria-label', tr(`正在上传 ${file.name}`, `Uploading ${file.name}`));
  const x = el('button', 'x', '×');
  x.type = 'button';
  x.setAttribute('aria-label', tr(`去掉 ${file.name}`, `Remove ${file.name}`));
  x.addEventListener('click', () => {
    if (sending) return;
    waiting = waiting.filter((w) => w !== entry);
    card.remove();
    fileList.hidden = waiting.length === 0;
    say(tr(`去掉了 ${file.name}，还有 ${waiting.length} 个文件。`, `Removed ${file.name}; ${waiting.length} file(s) left.`));
    (fileList.querySelector('.x') || ask)?.focus();
  });
  card.append(pic, what, bar, x);
  if (PICTURE.test(file.type)) {
    const reader = new FileReader();
    reader.onload = () => {
      const img = new Image();
      img.alt = '';
      img.onload = () => {
        img.onload = null;
        // A whole photo as a data: address is tens of megabytes: the card keeps a small copy of it.
        const scale = Math.max(96 / img.naturalWidth, 96 / img.naturalHeight);
        if (scale < 1) {
          const c = document.createElement('canvas');
          c.width = Math.round(img.naturalWidth * scale);
          c.height = Math.round(img.naturalHeight * scale);
          c.getContext('2d').drawImage(img, 0, 0, c.width, c.height);
          img.src = c.toDataURL('image/webp', 0.8);
        }
        pic.replaceChildren(img);
      };
      img.onerror = () => (pic.textContent = kindOf(file));
      img.src = reader.result;
    };
    reader.onerror = () => (pic.textContent = kindOf(file));
    reader.readAsDataURL(file);
  } else {
    pic.textContent = kindOf(file);
  }
  return Object.assign(entry, { card, bar });
}

/** Adds files to the list, as far as one message can carry them; what does not fit is said, not sent. */
function addFiles(files, folders = 0) {
  if (!composer || !fileList || sending) return;
  showError('');
  const no = [];
  if (folders) no.push(tr('文件夹不能直接加：先压缩成 zip 再拖进来。', 'A folder cannot be added as it is: zip it first.'));
  let total = waiting.reduce((n, w) => n + w.file.size, 0);
  let added = 0;
  for (const file of files) {
    if (waiting.length >= limits.files) {
      no.push(tr(`一条消息最多附 ${limits.files} 个文件，多出来的没有加上。`, `A message takes at most ${limits.files} files; the rest were not added.`));
      break;
    }
    if (!file.size) no.push(tr(`「${file.name}」是空的，没有加上。`, `“${file.name}” is empty and was not added.`));
    else if (file.size > limits.file) no.push(tr(`「${file.name}」有 ${sizeText(file.size)}，没有加上：一个文件最多 ${sizeText(limits.file)}。`, `“${file.name}” is ${sizeText(file.size)} and was not added: a file can be ${sizeText(limits.file)} at most.`));
    else if (total + file.size > limits.total) no.push(tr(`「${file.name}」没有加上：一条消息的文件加起来最多 ${sizeText(limits.total)}。`, `“${file.name}” was not added: the files of one message can be ${sizeText(limits.total)} together at most.`));
    else {
      total += file.size;
      const entry = fileCard({ file });
      waiting.push(entry);
      fileList.append(entry.card);
      added += 1;
    }
  }
  fileList.hidden = waiting.length === 0;
  if (no.length) showError(no.join(' '));
  if (added) say(tr(`加了 ${added} 个文件，一共 ${waiting.length} 个。`, `Added ${added} file(s), ${waiting.length} in all.`));
  if (mode() === 'mini') setMode('floating', true);
  else if (ask && !ask.disabled) ask.focus();
}

/** While the files go up: the cards show how far each has got, and nothing in the box changes under them. */
function setSending(on, failed) {
  sending = on;
  composer.classList.toggle('sending', on);
  if (ask) ask.readOnly = on;
  const sendBtn = $('.send', composer);
  if (sendBtn) sendBtn.disabled = on || running;
  for (const w of waiting) {
    w.bar.hidden = !on;
    if (on) w.bar.value = 0;
    w.card.classList.toggle('failed', !!failed);
  }
}

/** The request carries the files one after another: each card fills as its own bytes go out. */
function showProgress(loaded, total) {
  const sent = (loaded / (total || 1)) * waiting.reduce((n, w) => n + w.file.size, 0);
  let before = 0;
  for (const w of waiting) {
    w.bar.value = Math.max(0, Math.min(1, (sent - before) / w.file.size));
    before += w.file.size;
  }
}

/** `send` for a body with files in it: the same answer, and how much has gone up meanwhile (`fetch` cannot tell). */
function upload(url, body, onProgress) {
  return new Promise((resolve, reject) => {
    const x = new XMLHttpRequest();
    x.open('POST', url);
    x.setRequestHeader('x-hc-fetch', '1');
    x.upload.onprogress = (e) => e.lengthComputable && onProgress(e.loaded, e.total);
    x.onload = () => {
      if (x.status >= 200 && x.status < 300) resolve();
      else if (x.status === 413) reject(new Error(tr('这些文件加起来太大，没有发出去。去掉几个再发。', 'These files are too large together and were not sent. Remove some and send again.')));
      else reject(new Error(x.responseText || tr(`出错了（${x.status}）`, `Something went wrong (${x.status})`)));
    };
    x.onerror = () => reject(new Error(tr('没有发出去：网络断了，或者服务器没有回应。文件还在，可以再发一次。', 'Not sent: the network dropped, or the server did not answer. The files are still here; send again.')));
    x.send(body);
  });
}

fileInput?.addEventListener('change', () => {
  addFiles([...fileInput.files]);
  // The list holds them now; emptied, the input can be given the same file again.
  fileInput.value = '';
});

ask?.addEventListener('paste', (e) => {
  const data = e.clipboardData;
  const files = [...(data?.files || [])];
  // A sheet or a document copies its cells as text and as a picture of them: that paste is the text.
  if (!files.length || (data.types.includes('text/plain') && data.types.includes('text/html'))) return;
  e.preventDefault();
  addFiles(files);
});

// Dragging: while files are over the page, letting go anywhere is this page's to handle (the browser would open
// the file in place of the admin); over the chat it adds them, elsewhere it does nothing. A file input keeps its
// own way of taking a drop.
let dragEnds = 0;

function dragging(over) {
  document.documentElement.classList.toggle('file-drag', over !== null);
  if (chat && chat.classList.contains('dropping') !== !!over) {
    chat.classList.toggle('dropping', !!over);
    if (over) say(tr('松手，把文件加进对话。', 'Let go to add the files to the chat.'));
  }
  clearTimeout(dragEnds);
  // No event says the drag left the window or was given up: it is over when `dragover` stops coming.
  if (over !== null) dragEnds = setTimeout(() => dragging(null), 600);
}

const dragsFiles = (e) => [...(e.dataTransfer?.types || [])].includes('Files') && !e.target.closest?.('input[type=file]');

document.addEventListener('dragover', (e) => {
  if (!dragsFiles(e)) return;
  e.preventDefault();
  const over = !!chat?.contains(e.target);
  e.dataTransfer.dropEffect = over ? 'copy' : 'none';
  dragging(over);
});

document.addEventListener('drop', (e) => {
  if (!dragsFiles(e)) return;
  e.preventDefault();
  const over = !!chat?.contains(e.target);
  dragging(null);
  if (!over) return;
  const items = [...(e.dataTransfer.items || [])].filter((i) => i.kind === 'file');
  const folders = items.filter((i) => i.webkitGetAsEntry?.()?.isDirectory);
  const files = items.length ? items.filter((i) => !folders.includes(i)).map((i) => i.getAsFile()).filter(Boolean) : [...e.dataTransfer.files];
  addFiles(files, folders.length);
});

async function sendMessage(body, onProgress) {
  showError('');
  askToNotify();
  try {
    await (onProgress ? upload('/admin/chat', body, onProgress) : send('/admin/chat', body));
  } catch (e) {
    showError(e.message);
    return false;
  }
  setRunning(true);
  // What the assistant changes from now on is this tab's: the entries after the newest one shown so far.
  if (frame) {
    line.from = Math.max(0, ...$$('.chg[data-entry]', log || document).map((a) => Number(a.dataset.entry)));
    keepLine();
  }
  listen();
  return true;
}

function setRunning(on) {
  running = on;
  shell?.classList.toggle('busy', on);
  if (ask) {
    ask.disabled = on;
    ask.placeholder = on ? tr('正在处理…', 'Working…') : tr('想改什么，直接说。文件和图片可以拖进来。', 'Say what to change. Drop in files and pictures.');
  }
  const sendBtn = $('.send', composer || document);
  if (sendBtn) sendBtn.disabled = on || sending;
}

composer?.addEventListener('submit', async (e) => {
  const by = e.submitter;
  const action = by?.getAttribute('formaction');
  e.preventDefault();
  if (action === '/admin/prefs') return setMode(by.value, true);
  if (action === '/admin/chat/stop') return send('/admin/chat/stop', form({})).catch((err) => showError(err.message));
  if (sending) return;
  const body = new FormData(composer);
  body.set('ctx', ctxText());
  // The files are the list's, not the input's (which is empty once the list took them).
  body.delete('files');
  for (const w of waiting) body.append('files', w.file, w.file.name);
  if (!String(body.get('text') || '').trim() && !waiting.length) return;
  const withFiles = waiting.length > 0;
  if (withFiles) setSending(true);
  const sent = await sendMessage(body, withFiles ? showProgress : null);
  if (withFiles) setSending(false, !sent);
  if (sent) {
    composer.reset();
    fitAsk();
    waiting = [];
    fileList?.replaceChildren();
    if (fileList) fileList.hidden = true;
    picked = [];
    renderChips();
    if (ctxInput) ctxInput.value = currentCtx;
    if (mode() === 'floating') openLog(true);
  }
});

// Enter sends, Shift+Enter is a new line. An Enter that only ends a word being composed (Chinese, Japanese or
// Korean input picking its characters) is neither: it belongs to the input method. Browsers say so in different
// ways: `isComposing`, key code 229, or (Safari) an ordinary Enter that arrives just after the composition ended.
let composing = false;
let composedAt = 0;
ask?.addEventListener('compositionstart', () => (composing = true));
ask?.addEventListener('compositionend', () => {
  composing = false;
  composedAt = Date.now();
});
ask?.addEventListener('keydown', (e) => {
  if (e.key !== 'Enter' || e.shiftKey) return;
  if (e.isComposing || composing || e.keyCode === 229 || Date.now() - composedAt < 80) return;
  e.preventDefault();
  composer.requestSubmit();
});

/** The box is as tall as what is typed in it, up to a few lines; then it scrolls. */
function fitAsk() {
  if (!ask) return;
  ask.style.height = 'auto';
  if (ask.value) ask.style.height = `${Math.min(ask.scrollHeight, 168)}px`;
}
ask?.addEventListener('input', fitAsk);
ask?.addEventListener('focus', () => mode() === 'floating' && openLog(true));
chat?.addEventListener('click', askToNotify);

// Forms inside the log (example prompts, ask_user options) and the chat's own small forms.
document.addEventListener('submit', async (e) => {
  const f = e.target;
  // By path: the listener above has added `?system=` to the action by now.
  const at = new URL(f.action, location.href).pathname;
  if (log?.contains(f) && at === '/admin/chat') {
    e.preventDefault();
    // The log as the event stream redraws it carries no token of its own: this page's goes with the form.
    const body = new FormData(f, e.submitter);
    body.set('csrf', csrf);
    sendMessage(body);
  } else if ((log?.contains(f) || f.matches('[data-standing]')) && /\/admin\/(requests\/\d+\/(approve|decline)|chat\/approval\/revoke|chat\/undo\/\d+|settings\/channels\/(pin|dismiss|telegram|add))$/.test(at)) {
    // A request's yes or no, taking back a standing approval or a direct publish, a step of connecting a chat app:
    // the log is drawn again with the outcome.
    e.preventDefault();
    const body = new FormData(f, e.submitter);
    body.set('csrf', csrf);
    await send(f.action, body).catch((err) => showError(err.message));
    fetchView();
  } else if (f.matches('[data-new]')) {
    e.preventDefault();
    await send('/admin/chat/new', new FormData(f)).catch((err) => showError(err.message));
    fetchView();
  } else if (f.matches('[data-size], [data-mini]') && e.submitter?.name === 'chat') {
    e.preventDefault();
    setMode(e.submitter.value, true);
    if (mode() === 'floating') openLog(running ? false : true);
  }
});
$('[data-log-close]')?.addEventListener('click', () => openLog(false));

// A reply can be taken away as text: its button copies the reply as it was written (the button carries it), and
// says so.
log?.addEventListener('click', async (e) => {
  const b = e.target.closest('[data-copy]');
  if (!b) return;
  try {
    await navigator.clipboard.writeText(b.dataset.copy.trim());
    b.textContent = tr('已复制', 'Copied');
  } catch (_) {
    b.textContent = tr('没复制成', 'Not copied');
  }
  setTimeout(() => (b.textContent = tr('复制', 'Copy')), 1600);
});

document.addEventListener('keydown', (e) => {
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k' && chat) {
    e.preventDefault();
    atOnce(() => {
      if (mode() === 'mini') setMode('floating', true, true);
      else ask?.focus();
    });
  }
  if (e.key === 'Escape') {
    if (pickOn) setPick(false);
    atOnce(() => $$('details[data-menu][open]').forEach((d) => d.removeAttribute('open')));
  }
});

// ---------- the event stream ----------

let source = null;

/** Opens the stream only while a turn runs: each tab otherwise holds no connection. */
function listen() {
  if (source || !shell) return;
  source = new EventSource(`/admin/chat/events?since=${encodeURIComponent(shell.dataset.chatId || '0-0')}`);
  source.onmessage = (e) => apply(JSON.parse(e.data));
}

function fetchView() {
  // One answer of the stream, right away: the id it is given is never the current one.
  const once = new EventSource('/admin/chat/events?since=0-x');
  once.onmessage = (e) => {
    once.close();
    apply(JSON.parse(e.data));
  };
  once.onerror = () => once.close();
}

/** What the server last wrote for an element of the log: the live one may have been opened, marked or pressed since. */
const wrote = new WeakMap();
/** The log's HTML as it was last drawn, and the folds of steps the person closed while this answer is written. */
let drawn = null;
const shut = new Set();
/** The parts of the log that are changed from inside, so that what did not change in them stays as it is. */
const KEPT = '.turn, details.steps, .steps > summary, .steps > ol, .reply.live';

/** Makes `live` hold what `next` holds and touches only what differs. A child that is the same as last time is
 * left alone: its picture is not loaded again, its entrance is not cut, its fold stays as the person left it.
 * One of the parts above is changed from inside; anything else is replaced. Children are matched by place, so one
 * put in before others redraws the ones after it, as the whole log was redrawn before. */
function redraw(live, next) {
  const from = [...live.children];
  const to = [...next.children];
  to.forEach((b, i) => {
    const a = from[i];
    const html = b.outerHTML;
    if (!a) live.append(b);
    else if ((wrote.get(a) ?? a.outerHTML) !== html) {
      if (a.tagName === b.tagName && a.matches(KEPT) && b.matches(KEPT)) redraw(a, b);
      else a.replaceWith(b);
    }
    wrote.set(a?.isConnected ? a : b, html);
  });
  from.slice(to.length).forEach((a) => a.remove());
}

// A fold of steps the person closes while the answer is being written stays closed: noted on the click (as the
// sidebar's folds are), which comes before the fold has changed.
log?.addEventListener('click', (e) => {
  const d = e.target.closest('.steps > summary')?.parentElement;
  if (!d || !running) return;
  if (d.open) shut.add(d.dataset.k);
  else shut.delete(d.dataset.k);
});
// What has arrived has arrived: opening the conversation again does not play it a second time.
for (const over of ['animationend', 'animationcancel']) log?.addEventListener(over, (e) => e.target.classList?.remove('new', 'arrive'));

function apply(view) {
  if (!shell || !log) return;
  const was = running;
  shell.dataset.chatId = view.id;
  if (view.html !== drawn) {
    drawn = view.html;
    const open = new Set($$('details[data-k][open]', log).map((d) => d.dataset.k));
    const nearBottom = log.scrollHeight - log.scrollTop - log.clientHeight < 80;
    const stepsBefore = log.querySelectorAll('.steps li').length;
    const turnsBefore = log.querySelectorAll('.turn').length;
    const next = document.createElement('template');
    next.innerHTML = view.html;
    // (An answer with no element in it is an error's text: shown as it is.)
    if (next.content.children.length) redraw(log, next.content);
    else log.innerHTML = view.html;
    // Only what is new arrives: a step just taken, a message just sent. What was there already does not move.
    [...log.querySelectorAll('.steps li')].slice(stepsBefore).forEach((li) => li.classList.add('new'));
    [...log.querySelectorAll('.turn')].slice(turnsBefore).forEach((t) => t.classList.add('arrive'));
    // The cursor is made again with the paragraph it ends: its pulse is set to the page's clock, so it goes on
    // from where it was instead of starting over.
    for (const a of log.getAnimations?.({ subtree: true }) || []) if (a.animationName === 'hcpulse') a.startTime = 0;
    chat.classList.toggle('has-log', !!$('.turn', log));
    for (const d of $$('details[data-k]', log)) {
      if (shut.has(d.dataset.k)) d.open = false;
      else if (open.has(d.dataset.k)) d.open = true;
    }
    if (nearBottom || view.running) log.scrollTop = log.scrollHeight;
    markActive();
  }
  if (!view.running) shut.clear();
  setRunning(view.running);
  if (!view.model && ask) ask.disabled = true;
  for (const el of $$('[data-status-label]')) el.textContent = view.status.label;
  setPhase(view.running ? view.status.phase : '', view.status.word);
  const step = $('[data-status-step]');
  if (step) step.textContent = view.status.step ? tr(`第 ${view.status.step} 步`, `Step ${view.status.step}`) : '';
  const miniStep = $('[data-mini-step]');
  if (miniStep) miniStep.textContent = view.status.step || '';
  setPending(view.pending);
  if (!view.running && source) {
    source.close();
    source = null;
  }
  // The assistant's changes from a message sent in this tab go on its line as they come.
  if (frame && line.from != null) {
    for (const a of $$('.chg[data-entry]', log)) if (Number(a.dataset.entry) > line.from) noteChange(Number(a.dataset.entry), { page: a.dataset.page });
    if (!view.running) {
      line.from = null;
      keepLine();
    }
  }
  if (was && !view.running) ended(view);
}

// While a turn runs the box says what kind of work is under way in one word (`view.status.phase`, and the
// server's word for it). The word changes when the kind of work does, and only then. The step itself is said
// beside the word.
let phase = '';

function showWord(text) {
  for (const el of $$('[data-status-word]')) {
    if (el.textContent === text) continue;
    el.textContent = text;
    // The new word comes in once, from just below. One that is still coming in is dropped first, so a second
    // change never starts on top of it.
    el.getAnimations?.().forEach((a) => a.cancel());
    if (!calm()) el.animate?.([{ opacity: 0, transform: 'translateY(4px)' }, { opacity: 1, transform: 'none' }], { duration: 160, easing: easeOut() });
  }
}

function setPhase(next, word) {
  if (next === phase) return;
  phase = next;
  if (next) showWord(word);
}

function setPending(n) {
  for (const el of $$('[data-publish]')) {
    // The one in the nav stays where it is, quiet when nothing waits.
    if (el.dataset.publish === 'nav') el.classList.toggle('idle', !n);
    else el.hidden = !n;
    const c = $('.count', el);
    // The number that changed rolls in, so a change that landed is seen to land. A roll still under way is left
    // to finish with the new number in it: it never starts over.
    if (c && c.textContent !== String(n) && n && !calm() && c.animate && !c.getAnimations().length) c.animate([{ opacity: 0, transform: 'translateY(4px)' }, { opacity: 1, transform: 'none' }], { duration: 200, easing: easeOut() });
    if (c) c.textContent = n;
  }
  const badge = $('[data-pending-badge]');
  if (badge) {
    badge.hidden = !n;
    badge.textContent = n;
  }
}

/** A turn finished: reload the preview, then say so where the admin will see it. */
function ended(view) {
  reloadFrames();
  if (view.stopped) return;
  const failed = !!view.error;
  const n = view.summary.changes;
  const text = failed ? view.error : n ? tr(`${view.summary.places}，${n} 处改动，都是草稿。`, `${view.summary.places}: ${n} changes, all drafts.`) : '';
  // A note where the admin will see it: not when the conversation is open in front of them, which says it itself.
  const inView = mode() === 'docked' || (mode() === 'floating' && chat?.classList.contains('open'));
  if (!inView || document.hidden) toast(failed ? tr('没做成', 'Not done') : n ? tr('改好了', 'Done') : tr('回复好了', 'Replied'), text, failed, n > 0);
  // What this page shows may be what was just changed: with the conversation beside it, show the page as it is
  // now. (On the workbench the preview was reloaded above; with the conversation floating, the note says so.)
  if (!failed && n > 0 && mode() === 'docked' && !shell.classList.contains('workbench')) refreshPage();
  if (document.hidden) {
    document.title = `${failed ? '! ' : '✓ '}${baseTitle}`;
    if ('Notification' in window && Notification.permission === 'granted') {
      try {
        new Notification(failed ? tr('对话没做成', 'The chat could not finish') : tr('改好了', 'Done'), { body: text, tag: 'hc-chat' });
      } catch (_) {}
    }
  }
}

/** Shows the page again as the server has it now, when nothing on it would be lost: nothing half typed in a form
 * or in the chat box, no file waiting, no menu open, no field in use. Otherwise it is left as it is. */
function refreshPage() {
  const busy = $('form.is-dirty') || (ask && ask.value.trim()) || picked.length || $('details[data-menu][open]') || $('.main :is(input, textarea, select):focus');
  if (!busy) location.reload();
}

document.addEventListener('visibilitychange', () => {
  if (!document.hidden) document.title = baseTitle;
});

function toast(title, text, failed, withChanges, link = null) {
  const box = $('[data-toasts]');
  if (!box) return;
  const t = document.createElement('div');
  t.className = `toast${failed ? ' bad' : ''}`;
  t.setAttribute('role', 'status');
  const top = document.createElement('div');
  top.className = 'top';
  const badge = document.createElement('span');
  badge.className = 'badge';
  badge.textContent = failed ? '!' : '✓';
  const strong = document.createElement('strong');
  strong.textContent = title;
  const close = document.createElement('button');
  close.type = 'button';
  close.className = 'ib sm';
  close.setAttribute('aria-label', tr('关闭', 'Close'));
  close.textContent = '×';
  close.addEventListener('click', () => dismiss(t));
  top.append(badge, strong, close);
  const p = document.createElement('p');
  p.textContent = text;
  const acts = document.createElement('div');
  acts.className = 'acts';
  if (withChanges) {
    const look = document.createElement('button');
    look.type = 'button';
    look.className = 'btn';
    look.textContent = tr('看看改了哪里', 'See what changed');
    look.addEventListener('click', () => {
      dismiss(t);
      const first = $$('.turn', log).pop()?.querySelector('.chg');
      if (first) goToChange(first);
    });
    acts.append(look);
  }
  if (link) {
    const a = document.createElement('a');
    a.className = 'btn';
    a.href = link.href;
    a.textContent = link.label;
    acts.append(a);
  }
  // The chat is beside the page already: no button to open it.
  const openChat = document.createElement('button');
  openChat.hidden = mode() === 'docked';
  openChat.type = 'button';
  openChat.className = 'btn2';
  openChat.textContent = tr('打开对话', 'Open chat');
  openChat.addEventListener('click', () => {
    dismiss(t);
    if (mode() === 'mini') setMode('floating', true);
    if (mode() === 'floating') openLog(true);
    ask?.focus();
  });
  acts.append(openChat);
  t.append(top, p, acts);
  box.append(t);
  setTimeout(() => dismiss(t), 12000);
}

if (running) listen();

// ---------- the site preview ----------

const frame = $('[data-frame=draft]');
const stage = $('[data-stage]');
const addr = $('[data-addr]');
let currentCtx = ctxInput?.value || '';
let page = { path: null, changes: [] };
const seen = new Map(); // page path -> change numbers seen there
let want = null; // a change to show once its page is ready
let navIndex = 0;
let pickOn = false;
let marksOn = !stage?.classList.contains('nomarks');
// Drafts come from the admin's preview entry (/_hc/preview/<token>); live is the live site ('' or its origin).
const previewBase = stage?.dataset.preview || '';
const liveBase = stage?.dataset.live || '';

function post(msg) {
  frame?.contentWindow?.postMessage(msg, '*');
}

function markColor() {
  return marksOn ? getComputedStyle(document.body).getPropertyValue('--mark').trim() || '#f5b700' : 'transparent';
}

function navTo(path) {
  if (!frame) return;
  frame.src = previewBase + path;
}

// Loaded again without the `#…` of its address: set to the address it is already at with one, a browser only
// scrolls and loads nothing, and the preview would go on showing what was there before the change.
// The page comes back where it was scrolled to (`keepAt`: the preview is asked once it is ready), and the
// preview dims a little until then (`reloading`, admin.css) so the swap is not a hard cut.
let keepAt = null; // the address being loaded again
const lit = () => stage?.classList.remove('reloading');
function reloadFrames() {
  const path = (page.path || stage?.dataset.path || '/').split('#')[0];
  keepAt = path;
  stage?.classList.add('reloading');
  for (const f of $$('[data-frame]')) {
    // Whatever comes back, even a page that cannot answer, ends the dimming.
    f.addEventListener('load', lit, { once: true });
    f.src = (f.dataset.frame === 'live' ? liveBase : previewBase) + path;
  }
}

function activate(n) {
  post({ type: 'hc:activate', n });
  const i = page.changes.indexOf(n);
  if (i >= 0) navIndex = i;
  updateNavigator();
  markActive(n);
}

function markActive(n = page.active) {
  page.active = n;
  for (const a of $$('.chg', log || document)) a.classList.toggle('on', n != null && a.dataset.n === String(n));
}

/** Shows a change: on this page, on a page where it was seen, on its own page, else follows its link. The bar
 * under the preview then offers to take it back, or to do it again. */
function goToChange(a) {
  const n = a.dataset.n ? Number(a.dataset.n) : null;
  focused = a.dataset.entry ? { id: Number(a.dataset.entry), state: a.dataset.entryState } : null;
  updateNavigator();
  if (!frame || n == null) return (location.href = a.href);
  if (page.changes.includes(n)) return activate(n);
  const where = [...seen].find(([, list]) => list.includes(n))?.[0] || a.dataset.page;
  if (!where) return (location.href = a.href);
  want = n;
  navTo(where);
}

document.addEventListener('click', (e) => {
  const a = e.target.closest?.('a.chg');
  if (a && frame) {
    e.preventDefault();
    goToChange(a);
  }
  for (const d of $$('details[data-menu][open]')) if (!d.contains(e.target)) d.removeAttribute('open');
});

function updateNavigator() {
  const nav = $('[data-navigator]');
  if (!nav) return;
  const n = page.changes.length;
  const count = $('[data-nav-count]', nav);
  count.hidden = n === 0 || !marksOn;
  $('[data-nav-text]', nav).textContent = tr(`本页 ${n} 处改动，还没发布`, `${n} unpublished changes on this page`);
  $('[data-nav-pos]', nav).textContent = `${Math.min(navIndex + 1, n)} / ${n}`;
  const take = $('[data-nav-take]', nav);
  take.hidden = !focused || focused.state === 'published';
  take.textContent = focused?.state === 'redo' ? tr('重做', 'Redo') : tr('撤销这处', 'Undo this');
  // The link is given its address only when shown: the page's own links are the back office's navigation.
  const gone = $('[data-nav-gone]', nav);
  gone.hidden = focused?.state !== 'published';
  if (!gone.hidden) gone.href = '/admin/releases';
  nav.hidden = count.hidden && !focused;
}

// ---------- taking a change back, and doing it again ----------
// Any change, the assistant's or one by hand, is taken back by the server (`/admin/hand/<id>/undo`), which puts
// its drafts back and says when it no longer can: it went live (the releases take it back then), or the same place
// was changed again another way. Later changes of the same place go with it; the admin is asked first.

/** A change shown from its card or from the line: {id, state: 'undo' | 'redo' | 'published'}. */
let focused = null;

/** Takes a change back (`redo`: does it again). Resolves to false when the admin says no to what goes with it;
 * throws with the server's words when it cannot be done. */
async function takeBack(id, redo) {
  const url = `/admin/hand/${id}/${redo ? 'redo' : 'undo'}`;
  let out = await canvasSave(url, { along: 0 });
  if (out.ask) {
    const which = out.which.map((w) => `· ${w}`).join('\n');
    const q = redo
      ? tr(`它是和后面 ${out.ask} 处改动一起撤销的，会一起重做：\n${which}\n继续吗？`, `It was undone together with ${out.ask} later changes, which are redone with it:\n${which}\nGo on?`)
      : tr(`同一处在它之后又改过 ${out.ask} 次，会一起撤销：\n${which}\n继续吗？`, `${out.ask} later changes of the same place are undone with it:\n${which}\nGo on?`);
    if (!window.confirm(q)) return false;
    out = await canvasSave(url, { along: out.ask });
    if (out.ask) return false;
  }
  // The pen's own undo steps were about the drafts as they were.
  done.length = 0;
  undone.length = 0;
  return true;
}

function cannotTakeBack(err, redo) {
  const gone = err.status === 410 ? { href: '/admin/releases', label: tr('发布记录', 'Releases') } : null;
  toast(redo ? tr('没重做成', 'Could not redo') : tr('没撤销成', 'Could not undo'), err.message, true, false, gone);
}

/** After a change was taken back or done again elsewhere than the line: the preview and the chat's cards anew. */
function retaken() {
  closeBar();
  reloadFrames();
  if (log) fetchView();
}

$('[data-nav-take]')?.addEventListener('click', async (e) => {
  if (!focused) return;
  const btn = e.currentTarget;
  const redo = focused.state === 'redo';
  btn.disabled = true;
  try {
    if (await takeBack(focused.id, redo)) {
      focused.state = redo ? 'undo' : 'redo';
      retaken();
    }
  } catch (err) {
    cannotTakeBack(err, redo);
    if (err.status === 410) focused.state = 'published';
  }
  btn.disabled = false;
  updateNavigator();
});

// Elsewhere (the publish review): a button that takes the newest change of a draft back, then shows the page anew.
document.addEventListener('click', async (e) => {
  const btn = e.target.closest?.('[data-take-back]');
  if (!btn) return;
  btn.disabled = true;
  try {
    if (await takeBack(Number(btn.dataset.takeBack), false)) return location.reload();
  } catch (err) {
    cannotTakeBack(err, false);
  }
  btn.disabled = false;
});

// ---------- the line of operations: the preview's back and forward ----------
// One line per tab, kept in sessionStorage (a reload keeps it; another tab has its own): the pages opened in the
// preview and the changes made from this tab, the assistant's and by hand, in the order they happened. Back over a
// page goes to the page before; back over a change takes it back and shows where it was. Forward does each again.
// A step that can no longer be undone or redone says why and is passed over, so the line never sticks.

const LINE = 'hc-line';
let line = { steps: [], at: -1, from: null };
try {
  line = { ...line, ...JSON.parse(sessionStorage.getItem(LINE) || '{}') };
} catch (_) {}
let walking = false; // the preview is going where the line took it: no new step
let walkingTo = null; // the element of the change walked over, to select once its page is there
if (frame) setHistory(canBack(), line.at < line.steps.length - 1);

/** Whether back goes anywhere: over a change (it is taken back), or to the page before. A change can be the
 * first step of all (the tab opened with no page reported yet): back still takes it back. */
function canBack() {
  return line.at > 0 || (line.at === 0 && !!line.steps[0]?.id);
}

function keepLine() {
  try {
    sessionStorage.setItem(LINE, JSON.stringify(line));
  } catch (_) {}
  setHistory(canBack(), line.at < line.steps.length - 1);
}

/** A new step. What was ahead (steps walked back over) is let go, as in a browser's history. */
function addStep(step) {
  line.steps = line.steps.slice(0, line.at + 1);
  line.steps.push(step);
  // ponytail: a line keeps its newest 300 steps; keep more if anyone ever walks back that far.
  if (line.steps.length > 300) line.steps.splice(0, line.steps.length - 300);
  line.at = line.steps.length - 1;
  keepLine();
}

/** A change was made from this tab: once on the line, with the page it was made on. */
function noteChange(id, where = {}) {
  if (!id || line.steps.some((s) => s.id === id)) return;
  addStep({ id, page: where.page || page.path || '/', src: where.src || null });
}

/** The page the line is on at step `i`. */
function pageAt(i) {
  for (let j = i; j >= 0; j--) if (line.steps[j]?.page) return line.steps[j].page;
  return null;
}

let walkBusy = false;
async function walk(by) {
  const step = line.steps[by < 0 ? line.at : line.at + 1];
  if (walkBusy || !step || (by < 0 && !canBack())) return;
  walkBusy = true;
  try {
    if (step.id) {
      try {
        if (!(await takeBack(step.id, by > 0))) return;
      } catch (err) {
        cannotTakeBack(err, by > 0);
      }
    }
    line.at += by;
    keepLine();
    focused = step.id ? { id: step.id, state: by < 0 ? 'redo' : 'undo' } : null;
    updateNavigator();
    const to = step.id || by > 0 ? step.page : pageAt(line.at);
    if (to && frame) {
      walking = true;
      walkingTo = step.src || null;
      navTo(to);
    }
  } finally {
    walkBusy = false;
  }
}

$('[data-nav-prev]')?.addEventListener('click', () => {
  const n = page.changes.length;
  if (n) activate(page.changes[(navIndex - 1 + n) % n]);
});
$('[data-nav-next]')?.addEventListener('click', () => {
  const n = page.changes.length;
  if (n) activate(page.changes[(navIndex + 1) % n]);
});

function setHistory(canBack, canForward) {
  const back = $('[data-back]');
  const fwd = $('[data-forward]');
  if (back) back.disabled = !canBack;
  if (fwd) fwd.disabled = !canForward;
}

function setPage(path) {
  page.path = path;
  // Shown as a person reads it: an address in Chinese is not a row of percent signs.
  let readable = path;
  try { readable = decodeURI(path); } catch (e) { /* as it came */ }
  if (addr && document.activeElement !== addr) addr.value = readable;
  currentCtx = `page:${path}`;
  if (ctxInput) ctxInput.value = currentCtx;
  const strong = $('[data-address] strong');
  if (strong) strong.hidden = path !== '/';
  const open = $('[data-open]');
  if (open) open.href = previewBase + path;
  const url = new URL(location.href);
  url.searchParams.set('p', path);
  history.replaceState(null, '', url);
}

window.addEventListener('message', (e) => {
  if (!frame || e.source !== frame.contentWindow || typeof e.data !== 'object' || !e.data) return;
  const m = e.data;
  if (m.type === 'hc:navigated') {
    setPage(m.path);
  } else if (m.type === 'hc:ready') {
    setPage(m.path);
    lit();
    // Loaded again by this page, the same page goes back where it was scrolled to; any other starts at its top.
    if (keepAt != null && String(m.path).split('#')[0] === keepAt) post({ type: 'hc:scroll-back' });
    keepAt = null;
    // Opening another page is a step on the line, unless the line itself (or a change being shown) brought it.
    const shown = walking || want != null;
    if (walking) {
      walking = false;
      if (walkingTo) post({ type: 'hc:focus', src: walkingTo });
      walkingTo = null;
    } else if (pageAt(line.at) !== m.path) {
      addStep({ page: m.path });
      if (!shown) focused = null;
    }
    keepLine();
    page.changes = Array.isArray(m.changes) ? m.changes : [];
    seen.set(m.path, page.changes);
    navIndex = 0;
    const dot = $('[data-page-dot]');
    if (dot) dot.hidden = page.changes.length === 0;
    post({ type: 'hc:mark-color', color: markColor() });
    if (pickOn) post({ type: 'hc:pick', on: true });
    updateNavigator();
    if (want != null && page.changes.includes(want)) activate(want);
    want = null;
  } else if (m.type === 'hc:picked') {
    // The frame runs the site's own scripts too: what it names is taken as a few short strings and nothing else.
    const short = (v) => (typeof v === 'string' ? v.slice(0, 300) : '');
    picked = (Array.isArray(m.items) ? m.items : [])
      .filter((p) => p && typeof p === 'object')
      .slice(0, 10)
      .map((p) => ({ path: short(p.path), selector: short(p.selector), text: short(p.text), change: Number.isInteger(p.change) ? p.change : null }));
    renderChips();
    if (mode() === 'mini') setMode('floating', true);
    else ask?.focus();
  }
});

$('[data-back]')?.addEventListener('click', () => walk(-1));
$('[data-forward]')?.addEventListener('click', () => walk(1));
$('[data-reload]')?.addEventListener('click', (e) => {
  if (!frame) return;
  e.preventDefault();
  reloadFrames();
});
$('[data-marks]')?.addEventListener('click', (e) => {
  if (!frame) return;
  e.preventDefault();
  marksOn = !marksOn;
  e.currentTarget.setAttribute('aria-pressed', String(marksOn));
  stage.classList.toggle('nomarks', !marksOn);
  post({ type: 'hc:mark-color', color: markColor() });
  if (!marksOn) post({ type: 'hc:activate', n: null });
  updateNavigator();
  const url = new URL(location.href);
  url.searchParams.set('marks', marksOn ? '1' : '0');
  history.replaceState(null, '', url);
});

const pickBtn = $('[data-pick]');
function setPick(on) {
  pickOn = on;
  pickBtn?.setAttribute('aria-pressed', String(on));
  post({ type: 'hc:pick', on });
}
if (pickBtn) {
  if (!frame) pickBtn.hidden = true;
  pickBtn.addEventListener('click', () => setPick(!pickOn));
}

// ---------- the canvas: the bar for the element selected in the preview ----------
// The preview reports what was selected (hc:select) and text typed into it (hc:text). It shares its frame with
// the site's own scripts, so nothing it says is trusted: this page sends each edit with its CSRF token and the
// server checks it. Style edits show at once (hc:style) and are saved as drafts.

const cbar = $('[data-cbar]');
let csel = null; // {src, tag, text, rect, style}

// Typing into a text of the page is everyone's who may write content; the bar below, with styles and layout, is
// a builder's. So what was typed is saved here, whether or not there is a bar.
let typedIn = null; // the element selected last: {src, tag}
let goOn = null; // the paragraph to go on writing in once the preview has loaded again
if (frame) {
  window.addEventListener('message', (e) => {
    if (e.source !== frame.contentWindow || typeof e.data !== 'object' || !e.data) return;
    const m = e.data;
    if (m.type === 'hc:select' && typeof m.src === 'string') typedIn = { src: m.src, tag: String(m.tag || '') };
    else if (m.type === 'hc:ready' && goOn) {
      post({ type: 'hc:edit', src: goOn });
      goOn = null;
    } else if (m.type === 'hc:text' && m.refused) {
      toast(tr('只能改文字', 'Only the words change'), tr('这段文字里夹着加粗、链接之类的格式：可以改里面的字，格式要在对话里说。', 'This text has bold, links or the like inside: its words change here, its formatting in the chat.'), true);
    } else if (m.type === 'hc:text' && typeof m.src === 'string' && typeof m.text === 'string') {
      const pieces = Array.isArray(m.pieces) ? JSON.stringify(m.pieces) : '';
      // The element said it shows one field of one record: the text is written there.
      const field = typeof m.field === 'string' ? m.field : '';
      const tag = typedIn?.src === m.src ? typedIn.tag : '';
      canvasSave('/admin/canvas/text', { src: m.src, tag, text: m.text, was: typeof m.was === 'string' ? m.was : '', pieces, field, next: m.next ? '1' : '' })
        .then((out) => {
          goOn = typeof out.edit === 'string' ? out.edit : null;
          // A record that was never live took its address from the title just written: its page is there now.
          if (out.path) return navTo(out.path);
          // A text the page shows from a record was changed there: say where, as a draft.
          if (out.record) toast(tr('改好了', 'Changed'), tr(`改在了「${out.record.collection}」的「${out.record.field}」里，是草稿。`, `Changed in ${out.record.collection}, ${out.record.field}: a draft.`), false, false, { href: `/admin/r/${out.record.id}`, label: tr('打开这条', 'Open it') });
          // New line breaks move the positions after them: the preview has to catch up.
          if (out.reload) reloadFrames();
        })
        .catch((err) => {
          reloadFrames();
          // Refused here (template code, data it cannot place): the same edit, written for the chat, one press away.
          const was = typeof m.was === 'string' ? m.was.trim() : '';
          if (err.status === 400 && was && !field && !m.src.startsWith('_hc/r/') && ask && !ask.value.trim()) {
            ask.value = tr(`在 ${pageAddress()} 这一页，把“${was}”改成“${m.text.trim()}”`, `On ${pageAddress()}, change “${was}” to “${m.text.trim()}”`);
            fitAsk();
            toast(tr('这段字要在对话里改', 'This text changes in the chat'), tr('它来自模板或数据，预览里改不了。已经替你写进对话框，按发送就改。', 'It comes from a template or data, so the preview cannot change it. The edit is written in the chat box: press send.'), true);
            return;
          }
          toast(tr('文字没改成', 'Text not changed'), err.message, true);
        });
    }
  });
}
let tierOnly = false;
// A hand edit since the page last loaded: it is shown by the element's own style until then, which holds at every
// width, so a change of width loads the page again to show what is kept for that width (`setWidth`).
let handEdited = false;

function canvasTier() {
  return tierOnly ? cbar.querySelector('[data-c-tier]').dataset.tier : 'all';
}

/** Posts an edit; the server's words when it is refused (with the `status`). A change it made goes on the line. */
async function canvasSave(url, fields) {
  const res = await fetch(url, { method: 'POST', body: form(fields), headers: { 'x-hc-fetch': '1' }, credentials: 'same-origin' });
  return saved(res);
}

async function saved(res) {
  if (!res.ok) {
    const err = new Error((await res.text()) || tr(`出错了（${res.status}）`, `Something went wrong (${res.status})`));
    err.status = res.status;
    throw err;
  }
  const out = await res.json();
  setPending(out.pending);
  setHand(out.hand);
  if (out.entry) noteChange(out.entry, { src: csel?.src });
  return out;
}

function hex(rgb) {
  const m = String(rgb).match(/\d+(\.\d+)?/g);
  if (!m || m.length < 3) return '#000000';
  if (m.length === 4 && Number(m[3]) === 0) return '#ffffff';
  return '#' + m.slice(0, 3).map((n) => Math.round(Number(n)).toString(16).padStart(2, '0')).join('');
}

// An element of a shared template (a layout, an include) changes on every page using it, unless "only this
// page" is on: then edits carry the page's address.
let onlyThisPage = false;
const pageAddress = () => (page.path || '/').split(/[?#]/)[0];

/** Shows one property in the preview at once and saves it as a draft; returns what it was (for undo). */
async function canvasPut(src, tag, tier, prop, value, scope) {
  post({ type: 'hc:style', src, prop, value });
  // The stylesheet gives a border width its solid style; the preview needs it too until it reloads.
  if (prop === 'border-width') post({ type: 'hc:style', src, prop: 'border-style', value: value ? 'solid' : '' });
  // The tag name lets the server refuse when another element now sits at this position.
  const out = await canvasSave('/admin/canvas/style', { src, tag, tier, prop, value, page: scope || '' });
  // A look a publish wrote into the page's file was taken out of the file: the preview shows the file again.
  if (out.reload) reloadFrames();
  return out.old ?? '';
}

// Undo and redo: each step is a list of {src, tag, tier, prop, old, value, scope}. Positions are only good
// until the page's files change, so both lists are cleared whenever the preview loads again.
const undone = [];
const done = [];
/** Shows whether there is anything to undo or redo (set by the pen, which owns the buttons). */
let refreshUndo = () => {};

/** Applies a step's edits to the selected element, saving each; on success it can be undone. */
async function canvasStep(src, edits) {
  if (!csel || csel.src !== src) return;
  handEdited = true;
  const step = [];
  const scope = onlyThisPage ? pageAddress() : '';
  const tag = csel.tag;
  try {
    for (const { tier, prop, value } of edits) step.push({ src, tag, tier, prop, value, scope, old: await canvasPut(src, tag, tier, prop, value, scope) });
  } catch (err) {
    toast(tr('没存上', 'Not saved'), err.message, true);
  }
  if (step.length) {
    done.push(step);
    undone.length = 0;
  }
  refreshUndo();
}

async function canvasSet(prop, value) {
  if (csel) await canvasStep(csel.src, [{ tier: canvasTier(), prop, value }]);
}

async function canvasUndo(redo) {
  const step = (redo ? undone : done).pop();
  if (!step) return;
  handEdited = true;
  try {
    for (const e of redo ? step : [...step].reverse()) await canvasPut(e.src, e.tag, e.tier, e.prop, redo ? e.value : e.old, e.scope);
    (redo ? done : undone).push(step);
  } catch (err) {
    toast(tr('没撤销成', 'Could not undo'), err.message, true);
  }
  refreshUndo();
}

/** Uploads an image for the canvas: added at `src` (`mode` add) or put into the `<img>` at `src` (replace). */
async function canvasImage(src, mode, file, tag = '', field = '') {
  const body = new FormData();
  body.set('csrf', csrf);
  body.set('field', field);
  body.set('src', src);
  body.set('mode', mode);
  body.set('tag', tag);
  body.set('file', file);
  return saved(await fetch('/admin/canvas/image', { method: 'POST', body, headers: { 'x-hc-fetch': '1' }, credentials: 'same-origin' }));
}

const ELEMENT_FAILED = {
  remove: () => tr('没删成', 'Not deleted'),
  duplicate: () => tr('没复制成', 'Not copied'),
  earlier: () => tr('没移成', 'Not moved'),
  later: () => tr('没移成', 'Not moved'),
};

/** Takes the selected element out of its template, copies it or moves it among its neighbours, then shows the
 * page again. Each is on the list of hand edits, where it can be taken back. */
async function canvasElement(action) {
  if (!csel) return;
  try {
    await canvasSave('/admin/canvas/element', { src: csel.src, tag: csel.tag, action });
    closeBar();
    reloadFrames();
  } catch (err) {
    toast(ELEMENT_FAILED[action](), err.message, true);
  }
}

const width = () => cbar.querySelector('[data-c-tier]').dataset.tier;

const PRESETS = {
  plain: { color: '', 'background-color': '', 'border-width': '', 'border-color': '', 'box-shadow': '' },
  dark: { color: '#ffffff', 'background-color': '#1d1d1f', 'border-width': '', 'box-shadow': '' },
  light: { color: '#1d1d1f', 'background-color': '#f5f5f7', 'border-width': '', 'box-shadow': '' },
  accent: { color: '#1d1d1f', 'background-color': '#f5b700', 'border-width': '', 'box-shadow': '' },
  outline: { 'background-color': 'transparent', 'border-width': '1.5px', 'border-color': '#1d1d1f', 'box-shadow': '' },
};
const ALIGNS = ['left', 'center', 'right'];

// The desktop preview is never narrower than a desktop (DESKTOP px, where the site's desktop edits apply): a
// narrower pane shows it scaled down, the way a thumbnail would. Tablet and phone previews are their real width.
const DESKTOP = 1024;
let frameScale = 1;
let barQueued = false; // the bar is waiting to be put in place in the next frame (placeBarSoon)
function fitFrames() {
  frameScale = 1;
  const desktop = stage.classList.contains('w-desktop');
  // Every pane is measured before any is changed: a write between two measurements would make the browser lay
  // the page out again for the second preview of a side-by-side view.
  const panes = $$('.preview').map((f) => ({ f, box: f.parentElement, w: f.parentElement.clientWidth, h: f.parentElement.clientHeight }));
  for (const { f, box, w, h } of panes) {
    const fit = desktop && w < DESKTOP;
    const s = fit ? w / DESKTOP : 1;
    f.style.flex = fit ? 'none' : '';
    f.style.width = fit ? `${DESKTOP}px` : '';
    f.style.height = fit ? `${h / s}px` : '';
    f.style.transform = fit ? `scale(${s})` : '';
    f.style.transformOrigin = fit ? '0 0' : '';
    box.style.overflow = fit ? 'hidden' : '';
    box.style.justifyContent = fit ? 'flex-start' : '';
    if (f === frame) frameScale = s;
  }
  // The bar over the selected element sits by the scale just set.
  placeBarSoon();
}
if (stage) {
  fitFrames();
  new ResizeObserver(fitFrames).observe(stage);
}

// The preview's width. Desktop, tablet and phone are links that load the whole admin again, and still do without
// this script. Here the stage changes width where it stands: the preview keeps its page and its place, and the
// two pictures change places in one short motion (admin.css, `vt-width`). The width lives in the address (`w`),
// where the links put it, and everything else that carries it on is told.
const WIDTHS = ['desktop', 'tablet', 'mobile'];
function setWidth(a, w) {
  stage.classList.remove(...WIDTHS.map((x) => `w-${x}`));
  stage.classList.add(`w-${w}`);
  fitFrames();
  // The menu says the new width: its button's picture and name, and the item that is checked.
  const menu = a.closest('details');
  for (const item of $$('a[data-w]', menu)) item.setAttribute('aria-checked', String(item === a));
  const summary = $('summary', menu);
  summary.setAttribute('aria-label', a.dataset.label);
  $('svg', summary).replaceWith($('svg', a).cloneNode(true));
  menu.removeAttribute('open');
  const url = new URL(location.href);
  url.searchParams.set('w', w);
  history.replaceState(null, '', url);
  const field = $('[data-address] input[name="w"]');
  if (field) field.value = w;
  // The view's other links (side by side, the live site) keep the width they are followed at.
  for (const link of $$('.main a[href]:not([data-w])')) {
    const u = new URL(link.href);
    if (u.origin !== location.origin || u.pathname !== '/admin' || !u.searchParams.has('w')) continue;
    u.searchParams.set('w', w);
    link.href = u.pathname + u.search;
  }
  // Hand edits are saved for the width being looked at, and for all widths again until said otherwise.
  const tier = cbar?.querySelector('[data-c-tier]');
  if (tier) tier.dataset.tier = w;
  tierOnly = false;
  if (handEdited) reloadFrames();
}
document.addEventListener('click', (e) => {
  const a = e.target.closest?.('a[data-w]');
  const w = a?.dataset.w;
  if (!a || !stage || !WIDTHS.includes(w) || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
  e.preventDefault();
  if (stage.classList.contains(`w-${w}`)) return a.closest('details')?.removeAttribute('open');
  // What is selected was measured at the old width: it lets go, as it did when the page loaded again.
  post({ type: 'hc:deselect' });
  closeBar();
  animate(() => {
    try {
      setWidth(a, w);
    } catch {
      location.href = a.href;
    }
  }, 'vt-width');
});

// The bar's own width and height. They change only when what it holds does (fillBar), so they are measured once
// after that and not at every move.
let barSize = null;
function placeBar() {
  if (!cbar || !csel || !frame) return;
  if (!barSize && !cbar.hidden) barSize = { w: cbar.offsetWidth, h: cbar.offsetHeight };
  const fr = frame.getBoundingClientRect();
  const st = stage.getBoundingClientRect();
  const s = frameScale;
  const r = { x: csel.rect.x * s, y: csel.rect.y * s, w: csel.rect.w * s, h: csel.rect.h * s };
  const h = barSize?.h || 40;
  const w = barSize?.w || 420;
  let top = fr.top - st.top + r.y - h - 14;
  if (top < 8) top = fr.top - st.top + r.y + r.h + 40;
  const left = Math.max(8, Math.min(fr.left - st.left + r.x - 4, st.width - w - 8));
  // Never under what floats over the preview at its foot (the chat at the bottom, the pen and its tools): above
  // the highest of them the bar crosses.
  for (const over of $$('.chat-floating .chat, [data-pen]')) {
    const o = over.getBoundingClientRect();
    if (!o.width || o.left - st.left > left + w || o.right - st.left < left) continue;
    if (top + h > o.top - st.top - 8) top = Math.max(8, Math.min(top, o.top - st.top - h - 8));
  }
  cbar.style.top = `${Math.round(top)}px`;
  cbar.style.left = `${Math.round(left)}px`;
}

/** Puts the bar in place once, in the next frame, however many times it is asked before then: a window being
 * resized reports several sizes between two frames. */
function placeBarSoon() {
  if (barQueued) return;
  barQueued = true;
  requestAnimationFrame(() => {
    barQueued = false;
    placeBar();
  });
}

function fillBar() {
  barSize = null;
  const s = csel.style;
  $('[data-c-size]', cbar).value = parseInt(s.fontSize, 10) || '';
  for (const b of $$('[data-c-toggle]', cbar)) {
    const prop = b.dataset.cToggle;
    const cur = prop === 'font-weight' ? (Number(s.fontWeight) >= 600 ? '700' : '400') : prop === 'font-style' ? s.fontStyle : s.textDecorationLine;
    b.setAttribute('aria-pressed', String(cur === b.dataset.on));
  }
  for (const [prop, key] of [['color', 'color'], ['background-color', 'backgroundColor']]) {
    $(`[data-c-dot="${prop}"]`, cbar).style.background = s[key];
    $(`[data-c-color="${prop}"]`, cbar).value = hex(s[key]);
  }
  const tierBtn = $('[data-c-tier]', cbar);
  const names = { desktop: tr('只改电脑', 'Desktop only'), tablet: tr('只改平板', 'Tablet only'), mobile: tr('只改手机', 'Phone only') };
  tierBtn.textContent = tierOnly ? names[tierBtn.dataset.tier] : tr('所有宽度', 'All widths');
  tierBtn.setAttribute('aria-pressed', String(tierOnly));
  const scope = $('[data-c-scope]', cbar);
  const pages = csel.pages || 1;
  // On a record's own page an element of the template can be styled for this record alone, or for all of them.
  const own = csel.own || csel.record != null;
  scope.hidden = (pages < 2 && !own) || csel.src.startsWith('_hc/r/');
  if (own) scope.textContent = onlyThisPage ? tr('只改这一条', 'This one only') : tr('每一条都改', 'Every one');
  else scope.textContent = onlyThisPage ? tr('只改这一页', 'This page only') : tr(`共用 · ${pages} 页`, `Shared · ${pages} pages`);
  scope.setAttribute('aria-pressed', String(onlyThisPage));
  scope.title = own
    ? tr('这个元素来自这类内容共用的模板。现在改的只是这一条的页面；点一下改成每一条都改。', 'This element is in the template every record of this kind shares. Edits now change this one record’s page only; click to change every one.')
    : tr('这个元素在共用的模板里，改了会影响所有用它的页面。点一下改成只改这一页。', 'This element is in a shared template: edits change every page using it. Click to edit this page only.');
  $('[data-c-image]', cbar).hidden = csel.tag !== 'img';
  // A link whose address is written in the page (not one that comes from data) can be pointed elsewhere.
  const linkMenu = $('[data-c-linkmenu]', cbar);
  linkMenu.hidden = typeof csel.href !== 'string';
  if (!linkMenu.open) $('[data-c-href]', cbar).value = csel.href || '';
  // A narrower width with edits of its own can go back to what the wider width shows.
  $('[data-c-reset]', cbar).hidden = width() === 'desktop' || !(csel.tiers || []).includes(width());
  placeBar();
}

/** Asks how many pages share the selected element and where it has edits of its own. */
async function canvasInfo() {
  const sel = csel;
  if (!sel) return;
  try {
    const res = await fetch(`/admin/canvas/info?src=${encodeURIComponent(sel.src)}&page=${encodeURIComponent(pageAddress())}`, { credentials: 'same-origin' });
    if (!res.ok || csel !== sel) return;
    Object.assign(sel, await res.json());
    post({ type: 'hc:shared', on: sel.pages > 1 && !(sel.record != null && onlyThisPage) });
    fillBar();
  } catch {
    // The bar works without it.
  }
}

function closeBar() {
  csel = null;
  if (cbar) cbar.hidden = true;
}

if (cbar && frame) {
  window.addEventListener('message', (e) => {
    if (e.source !== frame.contentWindow || typeof e.data !== 'object' || !e.data) return;
    const m = e.data;
    if (m.type === 'hc:select' && typeof m.src === 'string') {
      const same = csel?.src === m.src;
      csel = { src: m.src, tag: String(m.tag || ''), text: String(m.text || ''), rect: m.rect || {}, style: m.style || {}, pages: same ? csel.pages : 1, tiers: same ? csel.tiers : [], own: !!m.own, record: same ? csel.record : null };
      // A record's own page is that record's to lay out: an edit there is of this one record unless said otherwise.
      // Known as the element is selected, before the drag that may come with the same press is saved.
      if (!same) onlyThisPage = !!m.own;
      fillBar();
      cbar.hidden = false;
      placeBar();
      canvasInfo();
    } else if (m.type === 'hc:rect' && csel && m.rect) {
      csel.rect = m.rect;
      placeBar();
    } else if (m.type === 'hc:deselect' || m.type === 'hc:navigated' || m.type === 'hc:ready') {
      closeBar();
      // A page (re)loaded: positions may have moved, so old undo steps could hit other elements.
      if (m.type === 'hc:ready') {
        handEdited = false;
        done.length = 0;
        undone.length = 0;
        refreshUndo();
      }
    } else if (m.type === 'hc:move' && typeof m.src === 'string') {
      // Where things sit is an edit of the width being looked at.
      canvasStep(m.src, [{ tier: width(), prop: 'translate', value: `${Number(m.x) || 0}px ${Number(m.y) || 0}px` }]);
    } else if (m.type === 'hc:resize' && typeof m.src === 'string') {
      const edits = [];
      if (m.w != null) edits.push({ tier: width(), prop: 'width', value: `${Number(m.w)}px` });
      if (m.h != null) edits.push({ tier: width(), prop: 'height', value: `${Number(m.h)}px` });
      edits.push({ tier: width(), prop: 'translate', value: `${Number(m.x) || 0}px ${Number(m.y) || 0}px` });
      canvasStep(m.src, edits);
    } else if (m.type === 'hc:key' && csel) {
      if (m.key === 'undo' || m.key === 'redo') canvasUndo(m.key === 'redo');
      else if (m.key === 'delete') canvasElement('remove');
      else if (m.key === 'duplicate') canvasElement('duplicate');
    }
  });
  window.addEventListener('resize', placeBarSoon);
  $('[data-c-size]', cbar).addEventListener('change', (e) => {
    const n = Number(e.target.value);
    if (n >= 6 && n <= 400) canvasSet('font-size', `${n}px`);
  });
  for (const b of $$('[data-c-toggle]', cbar)) {
    b.addEventListener('click', () => {
      const on = b.getAttribute('aria-pressed') !== 'true';
      b.setAttribute('aria-pressed', String(on));
      canvasSet(b.dataset.cToggle, on ? b.dataset.on : b.dataset.off);
    });
  }
  for (const input of $$('[data-c-color]', cbar)) {
    input.addEventListener('input', () => { $(`[data-c-dot="${input.dataset.cColor}"]`, cbar).style.background = input.value; });
    input.addEventListener('change', () => canvasSet(input.dataset.cColor, input.value));
  }
  $('[data-c-align]', cbar).addEventListener('click', () => {
    const next = ALIGNS[(ALIGNS.indexOf(csel?.style.textAlign) + 1) % ALIGNS.length];
    if (csel) csel.style.textAlign = next;
    canvasSet('text-align', next);
  });
  for (const b of $$('[data-c-preset]', cbar)) {
    b.addEventListener('click', async () => {
      b.closest('details').removeAttribute('open');
      for (const [prop, value] of Object.entries(PRESETS[b.dataset.cPreset])) await canvasSet(prop, value);
    });
  }
  for (const b of $$('[data-c-set]', cbar)) {
    b.addEventListener('click', () => {
      b.closest('details').removeAttribute('open');
      canvasSet(b.dataset.cSet, b.dataset.v);
    });
  }
  $('[data-c-tier]', cbar).addEventListener('click', () => {
    tierOnly = !tierOnly;
    fillBar();
  });
  $('[data-c-scope]', cbar).addEventListener('click', () => {
    onlyThisPage = !onlyThisPage;
    if (csel) post({ type: 'hc:shared', on: csel.pages > 1 && !(csel.record != null && onlyThisPage) });
    fillBar();
  });
  $('[data-c-reset]', cbar).addEventListener('click', async () => {
    if (!csel) return;
    try {
      await canvasSave('/admin/canvas/reset', { src: csel.src, tier: width(), page: pageAddress() });
      reloadFrames();
    } catch (err) {
      toast(tr('没恢复成', 'Not reset'), err.message, true);
    }
  });
  const cfile = $('[data-c-file]', cbar);
  $('[data-c-image]', cbar).addEventListener('click', () => cfile.click());
  cfile.addEventListener('change', async () => {
    const file = cfile.files[0];
    cfile.value = '';
    if (!file || !csel) return;
    try {
      await canvasImage(csel.src, 'replace', file, csel.tag);
      closeBar();
      reloadFrames();
    } catch (err) {
      toast(tr('图片没换成', 'Image not replaced'), err.message, true);
    }
  });
  const saveLink = async () => {
    if (!csel) return;
    try {
      await canvasSave('/admin/canvas/link', { src: csel.src, tag: csel.tag, href: $('[data-c-href]', cbar).value });
      $('[data-c-linkmenu]', cbar).removeAttribute('open');
      closeBar();
      reloadFrames();
    } catch (err) {
      toast(tr('链接没改成', 'Link not changed'), err.message, true);
    }
  };
  $('[data-c-href-save]', cbar).addEventListener('click', saveLink);
  $('[data-c-href]', cbar).addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      saveLink();
    }
  });
  for (const b of $$('[data-c-move]', cbar)) {
    b.addEventListener('click', () => {
      b.closest('details').removeAttribute('open');
      canvasElement(b.dataset.cMove);
    });
  }
  $('[data-c-copy]', cbar).addEventListener('click', () => canvasElement('duplicate'));
  $('[data-c-remove]', cbar).addEventListener('click', () => canvasElement('remove'));
  for (const b of $$('[data-c-layer]', cbar)) {
    b.addEventListener('click', () => {
      b.closest('details').removeAttribute('open');
      if (!csel) return;
      const z = Math.max(-50, Math.min(50, (parseInt(csel.style.zIndex, 10) || 0) + Number(b.dataset.cLayer)));
      csel.style.zIndex = String(z);
      canvasStep(csel.src, [{ tier: width(), prop: 'z-index', value: String(z) }]);
    });
  }
  $('[data-c-hide]', cbar).addEventListener('click', (e) => {
    e.currentTarget.closest('details').removeAttribute('open');
    if (!csel) return;
    canvasStep(csel.src, [{ tier: width(), prop: 'display', value: 'none' }]);
    closeBar();
  });
  $('[data-c-ai]', cbar).addEventListener('click', () => {
    if (!csel) return;
    picked = [{ path: page.path || '/', selector: `[data-hc-src="${csel.src}"]`, text: csel.text, change: null }];
    renderChips();
    if (mode() === 'mini') setMode('floating', true);
    else ask?.focus();
  });
  document.addEventListener('keydown', (e) => {
    const typing = e.target.closest?.('input, textarea, [contenteditable]');
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'z' && !typing && (done.length || undone.length)) {
      e.preventDefault();
      canvasUndo(e.shiftKey);
    }
    if (e.key === 'Escape' && csel && !typing) {
      post({ type: 'hc:deselect' });
      closeBar();
    }
  });
}

// ---------- hand edits: what was changed by hand, and taking any of it back ----------

const handMenu = $('[data-hand]');

function setHand(n) {
  const badge = $('[data-hand-n]');
  if (!badge || typeof n !== 'number') return;
  badge.hidden = !n;
  badge.textContent = n;
  if (handMenu?.open) loadHand();
}

/** Fills the panel with the list the server keeps (it is the server's own HTML, with every value escaped). */
async function loadHand() {
  const list = $('[data-hand-list]', handMenu);
  try {
    const res = await fetch('/admin/hand', { credentials: 'same-origin' });
    if (!res.ok) throw new Error(await res.text());
    list.innerHTML = await res.text();
    localTimes(list);
  } catch (err) {
    list.textContent = err.message || tr('没读到手动改动的记录。', 'Could not read the hand edits.');
  }
}

if (handMenu && frame) {
  handMenu.addEventListener('toggle', () => {
    if (handMenu.open) loadHand();
  });
  handMenu.addEventListener('click', async (e) => {
    const undo = e.target.closest('[data-hand-undo]');
    if (undo) {
      undo.disabled = true;
      try {
        if (await takeBack(Number(undo.dataset.handUndo), false)) retaken();
        else undo.disabled = false;
      } catch (err) {
        cannotTakeBack(err, false);
        loadHand();
      }
      return;
    }
    // Clicking an entry shows where it is: its page, or its element on this page.
    const row = e.target.closest('.hand-what');
    if (row?.dataset.handPage) navTo(row.dataset.handPage);
    else if (row?.dataset.handSrc) post({ type: 'hc:focus', src: row.dataset.handSrc });
  });
}

// ---------- the site's navigation: a list of names and where they go ----------

const navMenu = $('[data-navl]');

/** Fills the panel with the links of the navigation of the page being looked at. */
async function loadNav() {
  const list = $('[data-navl-list]', navMenu);
  try {
    const res = await fetch(`/admin/navlinks?p=${encodeURIComponent(pageAddress())}`, { credentials: 'same-origin' });
    if (!res.ok) throw new Error(await res.text());
    list.innerHTML = await res.text();
  } catch (err) {
    list.textContent = err.message || tr('没读到导航。', 'Could not read the navigation.');
  }
}

if (navMenu && frame) {
  /** Saves one change of the navigation, then shows the page and the list as they are now. */
  const change = async (url, fields) => {
    try {
      await canvasSave(url, fields);
      closeBar();
      reloadFrames();
    } catch (err) {
      toast(tr('没改成', 'Not changed'), err.message, true);
    }
    loadNav();
  };
  navMenu.addEventListener('toggle', () => {
    if (navMenu.open) loadNav();
  });
  navMenu.addEventListener('change', (e) => {
    const row = e.target.closest('[data-navl-src]');
    if (!row) return;
    const src = row.dataset.navlSrc;
    if (e.target.matches('[data-navl-text]')) change('/admin/canvas/text', { src, tag: 'a', text: e.target.value });
    else if (e.target.matches('[data-navl-href]')) change('/admin/canvas/link', { src, tag: 'a', href: e.target.value });
  });
  navMenu.addEventListener('click', (e) => {
    const act = e.target.closest('[data-navl-act]');
    const row = act?.closest('[data-navl-src]');
    if (row) change('/admin/canvas/element', { src: row.dataset.navlSrc, tag: 'a', action: act.dataset.navlAct });
  });
  navMenu.addEventListener('submit', (e) => {
    const add = e.target.closest('[data-navl-add]');
    if (!add) return;
    e.preventDefault();
    change('/admin/navlinks/add', { p: pageAddress(), title: add.elements.title.value, href: add.elements.href.value });
  });
  // Typing in the list must not reach the page's shortcuts, and Enter in a field saves it.
  navMenu.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && e.target.matches('[data-navl-text], [data-navl-href]')) {
      e.preventDefault();
      e.target.blur();
    }
  });
}

const newPage = $('[data-newpage]');
if (newPage && frame) {
  const opener = $('[data-newpage-open]');
  const show = (on) => {
    newPage.hidden = !on;
    opener.setAttribute('aria-expanded', String(on));
    if (on) (newPage.elements.title || $('[data-newrec]', newPage))?.focus();
  };
  opener.addEventListener('click', () => show(newPage.hidden));
  $('[data-newpage-close]', newPage).addEventListener('click', () => show(false));
  newPage.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') show(false);
  });
  // A new record of a kind of content that has a page for each record: made as a draft, and its own page opens,
  // to be written on.
  for (const kind of $$('[data-newrec]', newPage)) {
    kind.addEventListener('click', async () => {
      try {
        const out = await canvasSave('/admin/canvas/record', { collection: kind.dataset.newrec });
        show(false);
        navTo(out.path);
      } catch (err) {
        toast(tr('没建成', 'Not made'), err.message, true);
      }
    });
  }
  newPage.addEventListener('submit', async (e) => {
    e.preventDefault();
    const f = newPage.elements;
    if (!f.title) return;
    try {
      // It goes into the 端 of the page being looked at.
      const out = await canvasSave('/admin/pages/new', { title: f.title.value, address: f.address.value, nav: f.nav.checked ? '1' : '', p: pageAddress() });
      show(false);
      newPage.reset();
      navTo(out.path);
      if (out.nav) toast(tr('网页建好了，导航没加上', 'Page made; no link added'), out.nav, true);
    } catch (err) {
      toast(tr('没建成', 'Not made'), err.message, true);
    }
  });
}

// ---------- warnings: hand edits that run off the screen, cover content or have tiny text ----------

const warnBtn = $('[data-warn]');
let warnings = [];
let warnAt = 0;
const WARN_TEXT = {
  overflow: () => tr('超出了屏幕', 'runs off the screen'),
  overlap: () => tr('盖住了别的内容', 'covers other content'),
  small: () => tr('字太小', 'text is too small'),
};
if (warnBtn && frame) {
  window.addEventListener('message', (e) => {
    if (e.source !== frame.contentWindow || typeof e.data !== 'object' || !e.data) return;
    if (e.data.type === 'hc:warnings' && Array.isArray(e.data.items)) {
      warnings = e.data.items.filter((w) => typeof w.src === 'string' && WARN_TEXT[w.kind]).slice(0, 50);
      warnAt = 0;
      warnBtn.hidden = !warnings.length;
      $('[data-warn-n]', warnBtn).textContent = warnings.length;
      const list = warnings.map((w) => WARN_TEXT[w.kind]()).join(tr('；', '; '));
      warnBtn.title = tr(`这个宽度下：${list}。点一下看下一处；接了对话模型时，对话框里会替你写好一句话，按发送让助手来调。`, `At this width: ${list}. Click to see the next one; with a model connected, a sentence for the assistant is written in the chat box, ready to send.`);
    } else if (e.data.type === 'hc:ready') {
      warnings = [];
      warnBtn.hidden = true;
    }
  });
  warnBtn.addEventListener('click', () => {
    if (!warnings.length) return;
    const w = warnings[warnAt % warnings.length];
    warnAt += 1;
    post({ type: 'hc:focus', src: w.src });
    // With a model connected, the same in words for the assistant, one press away: never over what is being
    // written in the box, and nothing at all where no model is (the page is fixed by hand as before).
    if (ask && !ask.disabled && !ask.value.trim()) {
      const names = { desktop: tr('电脑', 'desktop'), tablet: tr('平板', 'tablet'), mobile: tr('手机', 'phone') };
      const at = names[(stage?.className.match(/\bw-(desktop|tablet|mobile)\b/) || [])[1]] || names.desktop;
      const what = [...new Set(warnings.map((x) => WARN_TEXT[x.kind]()))].join(tr('、', ', '));
      ask.value = tr(`${pageAddress()} 这一页在${at}宽度下有 ${warnings.length} 处摆得不合适（${what}）。只调这一页在这个宽度下的摆法，别的宽度和别的页面不要动。`, `The page ${pageAddress()} has ${warnings.length} things that do not fit at ${at} width (${what}). Change only how this page is laid out at this width; leave other widths and other pages alone.`);
      fitAsk();
    }
    // Which problem this one is, in the button itself.
    $('[data-warn-n]', warnBtn).textContent = `${WARN_TEXT[w.kind]()} ${((warnAt - 1) % warnings.length) + 1}/${warnings.length}`;
  });
}

// ---------- the pen: tools that add elements, and undo/redo ----------

const pen = $('[data-pen]');
let placing = null; // an element just added, to put where the click was once the preview reloads
let penImage = null; // the image file chosen for the image tool, until the click that places it

if (pen && frame) {
  const tools = $('[data-pen-tools]', pen);
  const toggle = $('[data-pen-toggle]', pen);
  const pick = (kind) => {
    for (const b of $$('[data-tool]', pen)) b.setAttribute('aria-pressed', String(b.dataset.tool === kind));
    post({ type: 'hc:tool', kind });
  };
  refreshUndo = () => {
    $('[data-undo]', pen).disabled = !done.length;
    $('[data-redo]', pen).disabled = !undone.length;
  };
  toggle.addEventListener('click', () => {
    const open = toggle.getAttribute('aria-expanded') !== 'true';
    toggle.setAttribute('aria-expanded', String(open));
    tools.hidden = !open;
    stage.classList.toggle('pen-open', open);
    if (!open) pick(null);
    refreshUndo();
  });
  const penFile = $('[data-pen-file]', pen);
  for (const b of $$('[data-tool]', pen)) {
    b.addEventListener('click', () => {
      if (b.getAttribute('aria-pressed') === 'true') return pick(null);
      // The image tool asks for the picture first; the click on the page then says where.
      if (b.dataset.tool === 'image') return penFile.click();
      pick(b.dataset.tool);
    });
  }
  penFile.addEventListener('change', () => {
    penImage = penFile.files[0] || null;
    penFile.value = '';
    if (penImage) pick('image');
  });
  $('[data-undo]', pen).addEventListener('click', () => canvasUndo(false));
  $('[data-redo]', pen).addEventListener('click', () => canvasUndo(true));
  window.addEventListener('message', (e) => {
    if (e.source !== frame.contentWindow || typeof e.data !== 'object' || !e.data) return;
    const m = e.data;
    // Only the tool chosen here adds anything: a page script cannot add elements on its own.
    const chosen = $('[data-tool][aria-pressed="true"]', pen)?.dataset.tool;
    if (m.type === 'hc:add' && typeof m.src === 'string' && chosen && m.kind === chosen) {
      pick(null);
      // On a record's own page the preview names that record's rich text: what is added goes into it.
      const field = typeof m.field === 'string' ? m.field : '';
      const adding = chosen === 'image' ? (penImage ? canvasImage(m.src, 'add', penImage, '', field) : Promise.reject(new Error(tr('先选一张图片。', 'Choose an image first.')))) : canvasSave('/admin/canvas/add', { src: m.src, kind: chosen, field });
      penImage = null;
      adding
        .then((out) => {
          placing = { src: out.src, x: m.x, y: m.y, sx: m.sx, sy: m.sy };
          reloadFrames();
        })
        .catch((err) => toast(tr('没加上', 'Not added'), err.message, true));
    } else if (m.type === 'hc:drop' && m.file instanceof Blob && typeof m.src === 'string') {
      // A picture dragged or pasted into the page: uploaded, then put where it landed (or in place of the
      // picture it was dropped on), selected for its handles.
      const field = typeof m.field === 'string' ? m.field : '';
      canvasImage(m.src, m.replace ? 'replace' : 'add', m.file, typeof m.tag === 'string' ? m.tag : '', m.replace ? '' : field)
        .then((out) => {
          placing = { src: out.src, x: m.replace ? null : m.x ?? null, y: m.y ?? null, sx: m.sx, sy: m.sy };
          reloadFrames();
        })
        .catch((err) => toast(tr('图片没放上', 'Picture not placed'), err.message, true));
    } else if (m.type === 'hc:drop' && m.refused) {
      toast(tr('只能放图片', 'Pictures only'), tr('拖进来的不是图片：JPG、PNG、WebP、GIF 都可以。', 'What was dropped is not a picture: JPG, PNG, WebP or GIF.'), true);
    } else if (m.type === 'hc:ready' && placing) {
      post(Object.assign({ type: 'hc:place' }, placing));
      placing = null;
    }
  });
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && toggle.getAttribute('aria-expanded') === 'true') pick(null);
  });
}

// The publish toast and its query flag go away after a while.
const pubbed = $('[data-published]');
if (pubbed) {
  const url = new URL(location.href);
  url.searchParams.delete('published');
  history.replaceState(null, '', url);
  setTimeout(() => dismiss(pubbed), 6000);
}

// ---------- forms that show their buttons only once changed ----------

function snapshot(f) {
  const out = new Map();
  for (const el of f.elements) {
    if (!el.name || el.type === 'hidden' || el.type === 'submit' || el.type === 'button') continue;
    const v = el.type === 'checkbox' || el.type === 'radio' ? (el.checked ? el.value : '') : el.type === 'file' ? [...el.files].map((x) => x.name).join(',') : el.multiple ? [...el.selectedOptions].map((o) => o.value).join(',') : el.value;
    out.set(el.name, (out.get(el.name) || '') + '\u0000' + v);
  }
  return out;
}

for (const f of $$('form[data-dirty]')) {
  const start = snapshot(f);
  const count = $('[data-dirty-count]', f);
  const check = () => {
    const now = snapshot(f);
    const n = [...now].filter(([k, v]) => k !== 'note' && start.get(k) !== v).length;
    f.classList.toggle('is-dirty', n > 0);
    if (count) {
      count.hidden = n === 0;
      count.textContent = tr(`改了 ${n} 处，还没保存`, `${n} unsaved changes`);
    }
  };
  f.addEventListener('input', check);
  f.addEventListener('change', check);
  f.addEventListener('reset', () => setTimeout(check, 0));
  check();
}

// ---------- settings: the chat model ----------

document.addEventListener('change', (e) => {
  if (e.target.id === 'm-svc') {
    const url = $('#m-url');
    if (url) url.placeholder = e.target.selectedOptions[0]?.dataset.url || 'https://…';
  }
});

// Detect without leaving the page, so a key typed for it is still in the field when the admin saves.
document.addEventListener('submit', async (e) => {
  const f = e.target;
  if (!f.matches('[data-model-form]') || !e.submitter?.getAttribute('formaction')?.endsWith('/detect')) return;
  e.preventDefault();
  const key = $('#m-key', f)?.value || '';
  const res = await fetch('/admin/settings/model/detect', { method: 'POST', body: new FormData(f), credentials: 'same-origin' });
  const doc = new DOMParser().parseFromString(await res.text(), 'text/html');
  const fresh = $('#s-model', doc);
  const old = $('#s-model');
  const error = $('.settings > .note.bad', doc);
  if (!fresh || !old) return;
  if (error) fresh.prepend(error);
  old.replaceWith(fresh);
  const k = $('#m-key');
  if (k) k.value = key;
});

// ---------- settings: chat apps ----------

// While a sign-in or a pairing waits on the phone, ask now and then whether it moved, and draw it again when it
// did: the QR code gives way to "scanned", to the digits field, to "connected", with nothing to click. Settings
// shows it in its own section, the chat on a card.
{
  let seen = null;
  const waiting = () => $('#s-channels[data-watch]') || (log && $('.connect[data-watch]', log));
  if (waiting() || log) {
    setInterval(async () => {
      const box = waiting();
      if (!box) seen = null;
      if (!box || document.hidden) return;
      try {
        const { rev } = await (await fetch('/admin/settings/channels/state', { credentials: 'same-origin' })).json();
        if (seen !== null && rev !== seen) {
          if (box.id !== 's-channels') fetchView();
          else {
            const page = await (await fetch('/admin/settings', { credentials: 'same-origin' })).text();
            const fresh = $('#s-channels', new DOMParser().parseFromString(page, 'text/html'));
            if (fresh) {
              fresh.open = true;
              box.replaceWith(fresh);
              localTimes(fresh);
            }
          }
        }
        seen = rev;
      } catch {
        // The next ask will tell.
      }
    }, 2000);
  }
}

// Scheduled publishing: the time field is in the browser's zone, the server keeps UTC.
for (const tz of document.querySelectorAll('[data-tz]')) tz.value = String(-new Date().getTimezoneOffset());
localTimes(document);

// Settings: a link to one setting (/admin/settings#s-model) opens its row.
{
  const row = location.hash.length > 1 && document.getElementById(location.hash.slice(1));
  if (row && row.tagName === 'DETAILS') row.open = true;
}
