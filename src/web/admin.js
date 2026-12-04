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
// Whether a chat model is set up (the page says so, then every view of the chat): what asks the assistant shows only
// then.
let hasModel = !!ask && !ask.hasAttribute('data-no-model');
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

// The library's own page takes files anywhere outside the chat: they are stored, not sent to the assistant.
// Pictures: a file chosen is sent at once (the button beside it is for a page without scripts).
document.addEventListener('change', (e) => {
  // `form` follows an input's form="…": a picture's input on a page's form belongs to a form of its own.
  const form = e.target.form?.matches('[data-swap]') ? e.target.form : null;
  if (form && e.target.type === 'file' && e.target.files.length) form.requestSubmit();
});

const library = $('[data-upload]');
const intoLibrary = (e) => !!library && !chat?.contains(e.target);
if (library) {
  const input = $('input[type=file]', library);
  input.addEventListener('change', () => { if (input.files.length) { library.classList.add('sending'); library.requestSubmit(); } });
}

document.addEventListener('dragover', (e) => {
  if (!dragsFiles(e) && !(library && [...(e.dataTransfer?.types || [])].includes('Files'))) return;
  e.preventDefault();
  if (intoLibrary(e)) {
    e.dataTransfer.dropEffect = 'copy';
    library.classList.add('over');
    clearTimeout(library.hcOver);
    library.hcOver = setTimeout(() => library.classList.remove('over'), 300);
    return dragging(false);
  }
  const over = !!chat?.contains(e.target);
  e.dataTransfer.dropEffect = over ? 'copy' : 'none';
  dragging(over);
});

document.addEventListener('drop', (e) => {
  if (!dragsFiles(e) && !(library && [...(e.dataTransfer?.types || [])].includes('Files'))) return;
  e.preventDefault();
  if (intoLibrary(e)) {
    dragging(null);
    library.classList.remove('over');
    const input = $('input[type=file]', library);
    if (!e.dataTransfer.files.length) return;
    input.files = e.dataTransfer.files;
    library.classList.add('sending');
    return library.requestSubmit();
  }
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
  hasModel = !!view.model && !!ask;
  if (!hasModel && ask) ask.disabled = true;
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
  return t;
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

// The draft page speaks only through a channel its preview script makes, the first script of the page: it sends one
// port up here with the value the server wrote into its tag for that one load. The page's own scripts share its
// window and could post anything here, but cannot read that value (taken out of the tag before they run, and given
// only to a load into this frame). So a port is taken only once the server says its value is good, once, for this
// admin's preview: that answer also says which page it is (`shown`), never the frame. Nothing is posted to the
// frame's window. A later load's port takes over.
const fromFrame = []; // what takes the page's messages
let framePort = null;
let shown = null; // the page the frame's port is of, as the server said: {path, file, drawn} (drawn: which load)
let hellos = 0; // ports offered so far, in the order the pages loaded
let portAt = 0; // the one taken
// A page offers its hello again until it is answered (this script may start after the frame's page): a value is
// asked about once.
const helloed = new Set();
// Hellos asked about since the frame last loaded or was sent somewhere: a page cannot make the admin ask without
// end (the genuine one is its first message; a few more for pages that load in between).
const HELLOS_A_LOAD = 3;
let hellosAsked = 0;
frame?.addEventListener('load', () => { hellosAsked = 0; });
function onFrame(fn) { fromFrame.push(fn); }
window.addEventListener('message', (e) => {
  const m = e.data;
  if (!frame || e.source !== frame.contentWindow || !m || m.type !== 'hc:hello' || e.ports.length !== 1) return;
  const p = e.ports[0];
  const n = ++hellos;
  if (typeof m.once !== 'string' || !/^[0-9a-f]{32}$/.test(m.once) || helloed.has(m.once) || hellosAsked >= HELLOS_A_LOAD) return p.close();
  helloed.add(m.once);
  hellosAsked += 1;
  fetch('/admin/canvas/hello', { method: 'POST', body: form({ once: m.once }), headers: { 'x-hc-fetch': '1' }, credentials: 'same-origin' })
    .then((r) => (r.ok ? r.json() : null))
    .catch(() => null)
    .then((page) => {
      if (!page || n < portAt) return p.close();
      framePort?.close();
      framePort = p;
      portAt = n;
      p.postMessage({ type: 'hc:welcome' });
      shown = { path: String(page.path || '/'), file: String(page.file || ''), drawn: String(page.drawn || '') };
      const open = $('[data-open]');
      if (open) open.href = previewBase + shown.path;
      p.onmessage = (ev) => {
        if (p !== framePort || !ev.data || typeof ev.data !== 'object') return;
        // The page is left: the next one's hello is asked about.
        if (ev.data.type === 'hc:bye') {
          hellosAsked = 0;
          return;
        }
        for (const fn of fromFrame) fn(ev.data);
      };
    });
});

function post(msg) {
  framePort?.postMessage(msg);
}
// A press anywhere here ends what is being written in the frame, as a press elsewhere in the page would: the frame
// does not end an edit when focus leaves it, which the page's script can make happen.
if (frame) document.addEventListener('pointerdown', (e) => { if (e.isTrusted) post({ type: 'hc:end' }); }, true);

function markColor() {
  return marksOn ? getComputedStyle(document.body).getPropertyValue('--mark').trim() || '#f5b700' : 'transparent';
}

function navTo(path) {
  if (!frame) return;
  hellosAsked = 0;
  frame.src = previewBase + path;
}

// Loaded again without the `#…` of its address: set to the address it is already at with one, a browser only
// scrolls and loads nothing, and the preview would go on showing what was there before the change.
// The page comes back where it was scrolled to (`keepAt`: the preview is asked once it is ready), and the
// preview dims a little until then (`reloading`, admin.css) so the swap is not a hard cut. Loaded again after a
// write, the element written to is selected again (`src`, where it is now, as the server said).
let keepAt = null; // the address being loaded again
let reselect = null; // what is selected again then
const lit = () => stage?.classList.remove('reloading');
function reloadFrames(src = null) {
  const path = (page.path || stage?.dataset.path || '/').split('#')[0];
  keepAt = path;
  reselect = typeof src === 'string' && src ? src : null;
  hellosAsked = 0;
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

/** Takes a change back (`redo`: does it again). Resolves to what the server said (`said`: the change, in the
 * admin's words), or to false when the admin says no to what goes with it; throws with the server's words when it
 * cannot be done. */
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
  return out;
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
let arrived = null; // ends the wait for the page the line went to
/** Shows whether there is a change to undo or redo (set by the pen, which owns the buttons). */
let refreshUndo = () => {};
if (frame) setHistory(canBack(), line.at < line.steps.length - 1);

/** Whether back goes anywhere: over a change (it is taken back), or to the page before. A change can be the
 * first step of all (the tab opened with no page reported yet): back still takes it back. */
function canBack() {
  return line.at > 0 || (line.at === 0 && isChange(line.steps[0]));
}

/** Whether a step of the line is a change (one, `id`, or several made by one gesture, `ids`), not a page. */
const isChange = (s) => !!(s?.id || s?.ids?.length);

function keepLine() {
  try {
    sessionStorage.setItem(LINE, JSON.stringify(line));
  } catch (_) {}
  setHistory(canBack(), line.at < line.steps.length - 1);
  refreshUndo();
}

/** The change Cmd+Z (`by` -1) or Cmd+Shift+Z (1) walks over: the nearest one behind the line's place or ahead of
 * it, the pages between passed over; -1 when there is none. */
function changeFrom(by) {
  for (let i = by < 0 ? line.at : line.at + 1; i >= 0 && i < line.steps.length; i += by) if (isChange(line.steps[i])) return i;
  return -1;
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
  if (!id || line.steps.some((s) => s.id === id || s.ids?.includes(id))) return;
  addStep({ id, page: where.page || page.path || '/', src: where.src || null });
}

/** The changes one gesture made on several elements: one step of the line, taken back and done again together. */
function noteChanges(ids, src) {
  const all = [...new Set(ids.filter(Boolean))];
  if (all.length < 2) return noteChange(all[0], { src });
  addStep({ ids: all, page: page.path || '/', src: src || null });
}

/** The page the line is on at step `i`. */
function pageAt(i) {
  for (let j = i; j >= 0; j--) if (line.steps[j]?.page) return line.steps[j].page;
  return null;
}

// Presses wait their turn, none is dropped: each walks on once the one before has shown its page.
let walks = Promise.resolve();
let walkToast = null;
/** Back (`by` -1) or forward (1) one step of the line; `change`: to the nearest change, the pages between passed
 * over (Cmd+Z, Cmd+Shift+Z and the pen's buttons). */
function walk(by, change = false) {
  walks = walks.then(() => walkOnce(by, change)).catch(() => {});
  return walks;
}

async function walkOnce(by, change) {
  // A copy still waiting for its place is not put anywhere once the line moves.
  placing = null;
  joining = null;
  const i = change ? changeFrom(by) : by < 0 ? line.at : line.at + 1;
  const step = line.steps[i];
  if (!step || (!change && by < 0 && !canBack())) return;
  let out = null;
  // Several changes of one gesture: back newest first, again in the order they were made.
  const ids = step.ids ? (by < 0 ? [...step.ids].reverse() : step.ids) : step.id ? [step.id] : [];
  for (const id of ids) {
    try {
      const got = await takeBack(id, by > 0);
      if (!got) return;
      out = out || got;
    } catch (err) {
      cannotTakeBack(err, by > 0);
      break;
    }
  }
  if (out && ids.length > 1) out = { said: tr(`一起改的 ${ids.length} 处：${out.said || ''} 等`, `${ids.length} changes made together: ${out.said || ''} and the others`) };
  line.at = by < 0 ? i - 1 : i;
  keepLine();
  focused = step.id ? { id: step.id, state: by < 0 ? 'redo' : 'undo' } : null;
  updateNavigator();
  // What it was, said (one at a time: the newest stands for a run of presses); the element it was on is selected
  // too, where it is still there to be.
  if (walkToast) dismiss(walkToast);
  if (out?.said) walkToast = toast(by < 0 ? tr('撤销了', 'Undone') : tr('重做了', 'Redone'), out.said);
  const to = isChange(step) || by > 0 ? step.page : pageAt(line.at);
  if (to && frame) {
    walking = true;
    walkingTo = step.src || null;
    const there = new Promise((r) => {
      arrived = r;
      setTimeout(r, 5000);
    });
    // A change is shown on its page loaded again: at the same address with a `#…`, a browser would only scroll.
    navTo(isChange(step) ? to.split('#')[0] : to);
    await there;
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
  // The address the frame reports is shown, but "open in a new tab" goes only where the server said this frame's
  // page is (`shown`).
  const url = new URL(location.href);
  url.searchParams.set('p', path);
  history.replaceState(null, '', url);
}

onFrame((m) => {
  if (m.type === 'hc:navigated') {
    setPage(m.path);
    arrived?.();
    arrived = null;
  } else if (m.type === 'hc:ready') {
    setPage(m.path);
    lit();
    arrived?.();
    arrived = null;
    // Loaded again by this page, the same page goes back where it was scrolled to; any other starts at its top.
    if (keepAt != null && String(m.path).split('#')[0] === keepAt) {
      post({ type: 'hc:scroll-back' });
      if (reselect) post({ type: 'hc:choose', src: reselect });
    }
    keepAt = null;
    reselect = null;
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
let lastSel = null; // the one selected before: a gesture made on it may still be on its way

// Typing into a text of the page is everyone's who may write content; the bar below, with styles and layout, is
// a builder's. So what was typed is saved here, whether or not there is a bar.
let typedIn = null; // the element selected last: {src, tag}
let goOn = null; // the paragraph to go on writing in once the preview has loaded again
let goOnTag = 'p';
let goOnEntry = null; // the step of the line that began it
// That paragraph while it is being written in: begun empty by Enter. An edit the person ends sends its words (none
// takes it out again); one that ends without the person (the page drew it away) sends nothing, the frame may not
// ask for it, and the admin takes the paragraph out itself (`dropBegun`), which the server does only while it is
// empty in its file. It is said of the load that drew it (`drawn`, `page`): the frame may be on another page now. Its
// place is named with the step that began it (`entry`): the server takes it out only while nothing changed there since,
// so another element that came to that place (it was deleted, the Enter taken back) is never taken for it.
let begun = null;
function dropBegun() {
  const { src, tag, drawn, page, entry } = begun;
  begun = null;
  canvasSave('/admin/canvas/text', { src, tag, text: '', was: '', field: '', page, drawn, begun: String(entry ?? '') })
    .then((out) => { if (out.reload) reloadFrames(); })
    .catch(() => {});
}
// Words of a drawn element changed in a file: once the same page has loaded again it must show them there. Still the
// old ones (the words in the file were something else: a value the code looks for, data), or the element gone (the
// edit broke what draws it): the edit is taken back (`checking`), and the element selected again to say why
// (`taken`). The page answers from its own DOM; a literal both shown and looked for by the code passes.
let checking = null;
let taken = null;
// An element a page that came in as it was writes between a `{{` (or `{%`, `{#`) and a later end of one, which
// the canvas reads as template code (canvas::mark_hidden).
const HIDDEN_WHY = tr('这里在文件里夹在一个“{{”和后面的“}}”（或“{%”“%}”、“{#”“#}”）中间：画板把这一段当成模板代码，读不出里面的元素，不能单独选中。请在对话里说要怎么改。', 'In the file this sits between a “{{” and a later “}}” (or “{%” “%}”, “{#” “#}”): the canvas reads that stretch as template code and cannot see the elements in it, so they cannot be selected on their own. Say in the chat what to change.');
const whyTaken = (c) => (c.gone
  ? tr('改完以后页面上这里的东西不见了：这段字也是程序用的值，改了它，画这里的程序就不对了，已经撤回了。请在对话里说要怎么改。', 'After the edit this part of the page was gone: the words are also a value the code uses, and changing them broke what draws it, so the edit was taken back. Say in the chat what to change.')
  : tr('改完以后页面上这里还是原来的字：这段字也是程序用的值或者数据，改到的是别的东西，已经撤回了。请在对话里说要怎么改。', 'The page still shows the old words here: they are also a value the code uses, or data, so the edit changed something else and was taken back. Say in the chat what to change.'));
if (frame) {
  onFrame((m) => {
    if (begun && m.type === 'hc:text' && m.src === begun.src) begun = null;
    else if (begun && (m.type === 'hc:deselect' || m.type === 'hc:navigated' || m.type === 'hc:ready' || (m.type === 'hc:select' && m.src !== begun.src))) dropBegun();
    if (m.type === 'hc:select' && typeof m.src === 'string') typedIn = { src: m.src, tag: String(m.tag || ''), el: String(m.drawn?.el || ''), field: typeof m.field === 'string' ? m.field : '' };
    if (m.type === 'hc:deselect') typedIn = null;
    if (m.type === 'hc:hidden') toast(tr('不能单独选中', 'Cannot be selected on its own'), HIDDEN_WHY, true);
    // Another page loaded first: nothing to look at for this edit, which stays as any edit does.
    if (m.type === 'hc:ready' && checking && checking.page !== shown?.path) checking = null;
    if (m.type === 'hc:ready' && checking) post({ type: 'hc:check', el: checking.el, was: checking.was, text: checking.text });
    else if (m.type === 'hc:checked' && checking && m.el === checking.el) {
      const c = checking;
      checking = null;
      if (m.shows !== 'new') takeBack(c.entry).then((ok) => { if (ok) { taken = { ...c, gone: m.shows !== 'old' }; reloadFrames(); } }).catch((err) => toast(tr('没能撤回', 'Not taken back'), err.message, true));
    } else if (m.type === 'hc:ready' && taken) {
      // Selected again to say why; once only: not found on the page, the reason goes out as a toast.
      const c = taken;
      post({ type: 'hc:choose', src: c.el });
      setTimeout(() => { if (taken === c) { taken = null; toast(tr('已撤回', 'Taken back'), whyTaken(c), true); } }, 2000);
    } else if (m.type === 'hc:select' && taken && m.drawn?.el === taken.el) {
      const c = taken;
      taken = null;
      // After the bar has taken this selection in.
      queueMicrotask(() => canvasWhy(whyTaken(c), tr(`把“${c.was}”改成“${c.text}”`, `Change “${c.was}” to “${c.text}”`)));
    } else if (m.type === 'hc:ready' && goOn) {
      post({ type: 'hc:edit', src: goOn });
      begun = { src: goOn, tag: goOnTag, entry: goOnEntry, drawn: shown?.drawn || '', page: shown?.file || '' };
      goOn = null;
    } else if (m.type === 'hc:text' && m.refused === 'pieces') {
      const was = String(m.was || '');
      canvasWhy(tr('这段字分成了几段：里面夹着别的元素，是脚本拼出来的。请在对话里说要怎么改。', 'Words in pieces: other elements sit inside them, put together by the script. Say in the chat what to change.'), tr(`把“${was}”改成`, `Change “${was}” to `));
    } else if (m.type === 'hc:text' && m.refused) {
      toast(tr('只能改文字', 'Only the words change'), tr('这段文字里夹着加粗、链接之类的格式：可以改里面的字，格式要在对话里说。', 'This text has bold, links or the like inside: its words change here, its formatting in the chat.'), true);
    } else if (m.type === 'hc:text' && typeof m.src === 'string' && typeof m.text === 'string') {
      // Only the element selected here is written to, as it was selected (its key; a drawn one's own key too), and
      // only into what it showed then (a record's field): an edit naming another is the page's own doing, not saved.
      const mine = typedIn && m.src === typedIn.src && (!m.src.includes(' ') || m.el === typedIn.el);
      if (!mine) return;
      const pieces = Array.isArray(m.pieces) ? JSON.stringify(m.pieces) : '';
      // The element showed one field of one record when it was selected: the text is written there.
      const { field, tag } = typedIn;
      // A drawn element's words are looked for in the files of the page it is on: its template, as the server said.
      canvasSave('/admin/canvas/text', { src: m.src, tag, text: m.text, was: typeof m.was === 'string' ? m.was : '', pieces, field, next: m.next ? '1' : '', page: shown?.file || '' })
        .then((out) => {
          goOn = typeof out.edit === 'string' ? out.edit : null;
          goOnEntry = goOn ? out.entry : null;
          // As the server begins it: an item after an item, else a paragraph.
          goOnTag = tag === 'li' ? 'li' : 'p';
          // A record that was never live took its address from the title just written: its page is there now.
          if (out.path) return navTo(out.path);
          // A text the page shows from a record was changed there: say where, as a draft.
          if (out.record) toast(tr('改好了', 'Changed'), tr(`改在了「${out.record.collection}」的「${out.record.field}」里，是草稿。`, `Changed in ${out.record.collection}, ${out.record.field}: a draft.`), false, false, { href: `/admin/r/${out.record.id}`, label: tr('打开这条', 'Open it') });
          if (m.src.includes(' ') && typeof m.el === 'string' && m.el && out.entry) checking = { el: m.el, was: String(m.was || '').trim(), text: m.text.trim(), entry: out.entry, page: shown?.path };
          // Words written in a file other pages use too changed on each of them.
          if (out.pages > 1) toast(tr('改好了', 'Changed'), tr(`这段字写在 ${out.file} 里，${out.pages} 个页面都用它：它们一起改了。`, `These words are written in ${out.file}, which ${out.pages} pages use: they all changed.`));
          // New line breaks move the positions after them: the preview has to catch up.
          // Selected again, unless writing goes on in the paragraph Enter began or another was selected meanwhile.
          if (out.reload) reloadFrames(goOn || csel?.src !== m.src ? null : m.src);
        })
        .catch((err) => {
          const was = typeof m.was === 'string' ? m.was.trim() : '';
          // Words the page's script draws that its files do not hold once: why, in the bar, and the same edit
          // written for the assistant there. The page shows its own words still, so it is not loaded again.
          if (m.src.includes(' ') && err.status === 400) return canvasWhy(err.message, tr(`把“${was}”改成“${m.text.trim()}”`, `Change “${was}” to “${m.text.trim()}”`));
          reloadFrames();
          // Refused here (template code, data it cannot place): the same edit, written for the chat, one press away.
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
// The edits after which the element is where it was: undone or done again, it is selected to show what it was.
const STAYS = /\/canvas\/(style|text|reset|link|alt)$/;
async function canvasSave(url, fields, into = null) {
  // Said by the admin, never by the frame: which load of the page the edit comes from (`on_drawn`).
  const res = await fetch(url, { method: 'POST', body: form({ drawn: shown?.drawn || '', ...fields }), headers: { 'x-hc-fetch': '1' }, credentials: 'same-origin' });
  return saved(res, STAYS.test(url) ? fields.src : null, into);
}

/** `into`: the changes of a gesture on several elements, gathered for one step of the line. */
async function saved(res, at = null, into = null) {
  if (!res.ok) {
    const err = new Error((await res.text()) || tr(`出错了（${res.status}）`, `Something went wrong (${res.status})`));
    err.status = res.status;
    throw err;
  }
  const out = await res.json();
  setPending(out.pending);
  setHand(out.hand);
  if (out.entry && into) into.push(out.entry);
  else if (out.entry) noteChange(out.entry, { src: at });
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
// What a page's script draws inside an element of a template several pages share differs from page to page: its looks
// are always this page's own, whatever is drawn on the others.
const sharedDrawn = () => !!csel?.drawn && csel.pages > 1;
const pageAddress = () => (page.path || '/').split(/[?#]/)[0];

/** Shows one property in the preview at once and saves it as a draft, as a step of `action` (one gesture's
 * properties are one change on the line, undone together). */
async function canvasPut(src, tag, tier, prop, value, scope, text = '', action = '', into = null) {
  post({ type: 'hc:style', src, prop, value });
  // The stylesheet gives a border width its solid style; the preview needs it too until it reloads.
  if (prop === 'border-width') post({ type: 'hc:style', src, prop: 'border-style', value: value ? 'solid' : '' });
  // The tag name lets the server refuse when another element now sits at this position.
  // A drawn element is called by its words on the list of hand edits.
  const out = await canvasSave('/admin/canvas/style', { src, tag, tier, prop, value, page: scope || '', text: text.slice(0, 60), action }, into);
  // A look a publish wrote into the page's file was taken out of the file: the preview shows the file again.
  if (out.reload) reloadFrames();
}

let actions = 0;
/** Applies one gesture's edits to the element `src`, saving each as one change. The element is taken as it was
 * when the gesture was made: a selection that moved on meanwhile (a nudge saved as another element is clicked) loses
 * nothing. `opts`: `who`, the element as it was selected (one of several); `into`, the changes of a gesture on
 * several, gathered; `alone`, for the selected one only, though others are selected with it. */
async function canvasStep(src, edits, opts = {}) {
  const sel = opts.who || (csel?.src === src ? csel : lastSel?.src === src ? lastSel : null);
  if (!sel) return;
  // Several selected: the same edits on each of them, one step of the line.
  if (!opts.who && !opts.into && !opts.alone && sel.group?.length) {
    const into = [];
    await canvasStep(src, edits, { who: sel, into });
    for (const g of sel.group) await canvasStep(g.src, edits, { who: g, into });
    noteChanges(into, src);
    return;
  }
  const action = `${Date.now().toString(36)}.${++actions}`;
  // Whether a drawn element is in a template other pages share is known once the server has said so.
  if (sel.drawn) await sel.info;
  handEdited = true;
  const scope = onlyThisPage || (sel.drawn && sel.pages > 1) ? pageAddress() : '';
  try {
    for (const { tier, prop, value } of edits) await canvasPut(src, sel.tag, tier, prop, value, scope, sel.text || '', action, opts.into);
  } catch (err) {
    toast(tr('没存上', 'Not saved'), err.message, true);
  }
  // What it looks like now, for the panel that shows it.
  if (csel?.src === src) post({ type: 'hc:measure' });
}

/** A move of several elements (a drag of them all, arrows, an alignment): each to its own place, one step of the
 * line. `moves`: [{src, tag, x, y}], the selected one among them when it moved. */
async function canvasMoves(moves) {
  const sel = [csel, lastSel].find((s) => s && moves.some((m) => m.src === s.src || s.group?.some((g) => g.src === m.src))) || null;
  // The place given to a copy an Alt-drag made joins the copy's step on the line.
  const join = joining && moves.length === 1 && moves[0].src === joining.src ? joining : null;
  if (join) joining = null;
  const into = join || moves.length > 1 ? [] : null;
  for (const m of moves) {
    // One the admin did not see selected (the group changed meanwhile) is still saved: its tag goes with it.
    const seen = m.src === sel?.src ? sel : sel?.group?.find((g) => g.src === m.src);
    const who = seen || (m.tag ? { src: m.src, tag: m.tag, text: '', drawn: null } : null);
    if (who) await canvasStep(m.src, [{ tier: width(), prop: 'translate', value: `${Number(m.x) || 0}px ${Number(m.y) || 0}px` }], { who, into });
  }
  if (join) joinStep(join.entry, into[0]);
  else if (into) noteChanges(into, moves[0].src);
}

let joining = null; // a copy an Alt-drag made, waiting for its place: {src, entry}
/** Adds the change `more` to the step of the line that holds `first`, so they are taken back together. */
function joinStep(first, more) {
  const s = line.steps.find((x) => x.id === first);
  if (!s || !more) return noteChange(more);
  s.ids = [first, more];
  delete s.id;
  keepLine();
}

async function canvasSet(prop, value) {
  if (csel) await canvasStep(csel.src, [{ tier: canvasTier(), prop, value }]);
}

/** Uploads an image for the canvas: added at `src` (`mode` add) or put into the `<img>` at `src` (replace). */
async function canvasImage(src, mode, file, tag = '', field = '', near = '') {
  const body = new FormData();
  body.set('csrf', csrf);
  body.set('field', field);
  body.set('near', near);
  body.set('src', src);
  body.set('mode', mode);
  body.set('tag', tag);
  body.set('drawn', shown?.drawn || '');
  // A picture sent now, or one the library has already ({url}).
  if (file instanceof Blob) body.set('file', file);
  else body.set('url', file.url);
  return saved(await fetch('/admin/canvas/image', { method: 'POST', body, headers: { 'x-hc-fetch': '1' }, credentials: 'same-origin' }), mode === 'replace' ? src : null);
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
  if (csel.group?.length && (action === 'remove' || action === 'duplicate')) return canvasElements(action);
  try {
    const out = await canvasSave('/admin/canvas/element', { src: csel.src, tag: csel.tag, action });
    closeBar();
    reloadFrames(out.src);
  } catch (err) {
    toast(ELEMENT_FAILED[action](), err.message, true);
  }
}

/** Deletes or copies every element selected. Each is named by its place in its file: the last in a file goes first,
 * so the places of those before it are still right. One step of the line. */
async function canvasElements(action) {
  const pos = (src) => { const at = src.lastIndexOf('#'); return [src.slice(0, at), Number(src.slice(at + 1))]; };
  const all = [csel, ...csel.group].sort((a, b) => {
    const [fa, na] = pos(a.src), [fb, nb] = pos(b.src);
    return fa === fb ? nb - na : fa < fb ? -1 : 1;
  });
  const into = [];
  try {
    for (const el of all) await canvasSave('/admin/canvas/element', { src: el.src, tag: el.tag, action }, into);
  } catch (err) {
    toast(ELEMENT_FAILED[action](), err.message, true);
  }
  noteChanges(into, null);
  closeBar();
  reloadFrames();
}

const width = () => cbar.querySelector('[data-c-tier]').dataset.tier;

const PRESETS = {
  plain: { color: '', 'background-color': '', 'border-width': '', 'border-color': '', 'box-shadow': '' },
  dark: { color: '#ffffff', 'background-color': '#1d1d1f', 'border-width': '', 'box-shadow': '' },
  light: { color: '#1d1d1f', 'background-color': '#f5f5f7', 'border-width': '', 'box-shadow': '' },
  accent: { color: '#1d1d1f', 'background-color': '#f5b700', 'border-width': '', 'box-shadow': '' },
  outline: { 'background-color': 'transparent', 'border-width': '1.5px', 'border-color': '#1d1d1f', 'box-shadow': '' },
  glass: { color: '#1d1d1f', 'background-color': '#ffffffb3', 'border-width': '1px', 'border-color': '#ffffff', 'box-shadow': '0 8px 24px -8px rgba(16,16,24,.25)' },
  sunrise: { color: '#ffffff', 'background-image': 'linear-gradient(135deg,#ff9a8b,#ff6a88)', 'border-width': '', 'box-shadow': '' },
};
// A plain look takes a gradient away too.
PRESETS.plain['background-image'] = '';
for (const k of ['dark', 'light', 'accent', 'outline', 'glass']) PRESETS[k]['background-image'] = 'none';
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
  // Beside the style panel, never under it.
  const room = st.width - (insp && !insp.hidden ? insp.offsetWidth : 0);
  let left = Math.max(8, Math.min(fr.left - st.left + r.x - 4, room - w - 8));
  // Never under what floats over the preview at its foot (the chat at the bottom, the pen and what it offers): the
  // bar moves aside when there is room beside it, and above it when there is not.
  for (const over of $$('.chat-floating .chat, [data-pen-toggle], [data-pen-tools]:not([hidden])')) {
    const o = over.getBoundingClientRect();
    if (!o.width || o.left - st.left > left + w || o.right - st.left < left) continue;
    if (top + h <= o.top - st.top - 8 || top >= o.bottom - st.top + 8) continue;
    const aside = o.left - st.left - w - 8;
    if (aside >= 8 && over.matches('[data-pen-toggle], [data-pen-tools]')) left = aside;
    else top = Math.max(8, Math.min(top, o.top - st.top - h - 8));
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
  $('[data-c-ai]', cbar).hidden = !hasModel;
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
  scope.hidden = (pages < 2 && !own) || csel.src.startsWith('_hc/r/') || sharedDrawn();
  if (own) scope.textContent = onlyThisPage ? tr('只改这一条', 'This one only') : tr('每一条都改', 'Every one');
  else scope.textContent = onlyThisPage ? tr('只改这一页', 'This page only') : tr(`共用 · ${pages} 页`, `Shared · ${pages} pages`);
  scope.setAttribute('aria-pressed', String(onlyThisPage));
  scope.title = own
    ? tr('这个元素来自这类内容共用的模板。现在改的只是这一条的页面；点一下改成每一条都改。', 'This element is in the template every record of this kind shares. Edits now change this one record’s page only; click to change every one.')
    : tr('这个元素在共用的模板里，改了会影响所有用它的页面。点一下改成只改这一页。', 'This element is in a shared template: edits change every page using it. Click to edit this page only.');
  // A page that came in as it was is its own file: its look changes on it alone, and the other pages of its kind
  // keep theirs. Said where the choice of pages would be, so nobody looks for the others to change.
  scope.disabled = !!csel.imported;
  if (csel.imported) {
    scope.hidden = false;
    scope.textContent = tr('只改这一页', 'This page only');
    scope.setAttribute('aria-pressed', 'true');
    scope.title = tr('这一页是原样包进来的，它是它自己的文件：这里改的样子只在这一页（自己画页面的前端，是它画出来的每个地址），同类的别的页面不跟着变。', 'This page came in as it was and is a file of its own: looks changed here show on this page alone (for a front end that draws its own pages, on every address it draws), and the other pages of its kind keep theirs.');
  }
  // What the page's script draws, it draws again as it wrote it: only how it looks is changed here.
  const drawn = csel.drawn;
  $('[data-c-imagemenu]', cbar).hidden = csel.tag !== 'img' || !!drawn;
  for (const b of $$('[data-c-copy], [data-c-remove]', cbar)) b.hidden = !!drawn;
  const kind = $('[data-c-kind]', cbar);
  // Every one of its kind, here and in the app's other views, or this one alone: the page shows how many it has
  // drawn here only, so one of a kind here is still a kind. A kind named by its tags alone, in a template other
  // pages share, would take in what they write there: only this one then.
  const alone = !!drawn?.bare && csel.pages > 1;
  if (alone && !drawn.one) post({ type: 'hc:scope', one: true });
  kind.hidden = !drawn || alone;
  if (drawn) {
    kind.textContent = drawn.one ? tr('只改这一个', 'This one only') : drawn.kinds > 1 ? tr(`同类 · ${drawn.kinds} 个`, `All like it · ${drawn.kinds}`) : tr('同类', 'All like it');
    kind.setAttribute('aria-pressed', String(drawn.one));
    kind.title = drawn.one
      ? tr('现在只改这一个（按它在页面里的位置找）。点一下改成同类的都改。', 'Edits now change this one only (found by where it sits). Click to change every one like it.')
      : drawn.kinds > 1
        ? tr(`页面的脚本画了 ${drawn.kinds} 个这样的元素，改了会一起变，别的视图里同类的也会变。点一下改成只改这一个。`, `The page’s script draws ${drawn.kinds} elements like this one: edits change them all, in its other views too. Click to change this one only.`)
        : tr('这里只有这一个，但别的视图里同类的也会一起变。点一下改成只改这一个。', 'Only this one shows here, but every one like it in the app’s other views changes too. Click to change this one only.');
  }
  $('[data-c-up]', cbar).hidden = !csel.path.length;
  $('[data-c-panel]', cbar).setAttribute('aria-pressed', String(inspOn));
  fillInsp();
  // Several selected: they can be lined up.
  $('[data-c-arrangemenu]', cbar).hidden = !csel.group?.length;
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
  canvasAsking(false);
  if (csel) lastSel = csel;
  csel = null;
  if (cbar) cbar.hidden = true;
  closeCtx();
  fillInsp();
}

// Where the pen's element went when that is not the place clicked: after a list (in it, the template would show it
// once for each item), or into the text of the item clicked. The bar says so when the element is selected.
let landed = null;
function noteLanded(out, own) {
  const why =
    out.landed === 'list'
      ? tr('放在了列表下方，只出现一次：放进列表里面的话，每一项都会多出一个。', 'Placed below the list, once: inside the list, every item would get one.')
      : out.landed === 'record' && !own
        ? tr('加进了这一项自己的内容：只有这一项有，别的不变。', 'Added to this item’s own text: only this item has it, the others stay as they are.')
        : '';
  landed = why ? { src: out.src, why } : null;
}

/** One short line on the bar: what comes before the colon, all of it where it is pointed at. */
function barNote(why) {
  const note = cbar && $('[data-c-note]', cbar);
  if (!note) return;
  const at = why.search(/[：:]/);
  note.textContent = at > 0 ? why.slice(0, at) : why;
  note.title = why;
  note.hidden = !why;
}
// Let go with Alt and moved instead of copied: why, said on the bar.
const NOT_COPIED = {
  drawn: () => tr('移动了，没有复制：这是页面的脚本画出来的，复制不了。', 'Moved, not copied: the page’s script draws it, so it cannot be copied.'),
  many: () => tr('移动了，没有复制：选中几个时，按住 Alt 拖动只移动它们。', 'Moved, not copied: with several selected, an Alt-drag moves them.'),
  list: () => tr('移动了，没有复制：这是列表的一项，复制它的话每一项都会多出一个。', 'Moved, not copied: it is an item of a list, and a copy would give every item one.'),
};

// The keyboard goes where the person works: once something is selected, and after a press on a button of the bar
// or the panel, its keys are the canvas's (a field keeps them; a button reached with the keyboard keeps its place).
function toCanvas() {
  if (!document.activeElement?.closest?.('input, textarea, select, [contenteditable], dialog')) frame?.focus();
}
/** A press with the pointer on a button of `box` gives the keyboard back to the canvas. */
function keysBack(box) {
  box.addEventListener('click', (e) => {
    if (e.detail > 0 && e.target.closest?.('button')) setTimeout(toCanvas);
  });
}

if (cbar && frame) {
  keysBack(cbar);
  onFrame((m) => {
    if (m.type === 'hc:select' && typeof m.src === 'string') {
      toCanvas();
      // Selected with it (shift-click, a frame): elements a template writes, one for each place in the files.
      const seen = new Set([m.src]);
      const group = (Array.isArray(m.group) ? m.group : [])
        .filter((g) => g && typeof g.src === 'string' && /^[^#\s]+#\d+$/.test(g.src) && !seen.has(g.src) && seen.add(g.src))
        .slice(0, 200)
        .map((g) => ({ src: g.src, tag: String(g.tag || ''), text: String(g.text || '').slice(0, 60), drawn: null }));
      const many = group.length ? group.length + 1 : 0;
      // Said once, for the element the pen just placed elsewhere than clicked; or how many are selected.
      barNote(landed?.src === m.src ? landed.why : many ? tr(`选中了 ${many} 个`, `${many} selected`) : '');
      landed = null;
      const same = csel?.src === m.src;
      // The same drawn element, only meant as its kind now or alone: what was chosen for it stays.
      const rescoped = !!csel?.drawn?.el && csel.drawn.el === String(m.drawn?.el || '');
      csel = {
        src: m.src, tag: String(m.tag || ''), text: String(m.text || ''), rect: m.rect || {}, style: m.style || {}, pages: same ? csel.pages : 1, tiers: same ? csel.tiers : [], own: !!m.own, record: same ? csel.record : null,
        // The elements it is in, nearest first; whether it holds others; a picture's own size and address.
        path: Array.isArray(m.path) ? m.path.filter((p) => p && typeof p.src === 'string').slice(0, 8) : [], child: !!m.child,
        img: m.img && typeof m.img === 'object' ? { w: Number(m.img.w) || 0, h: Number(m.img.h) || 0, src: String(m.img.src || '') } : null,
        href: same ? csel.href : undefined, alt: same ? csel.alt : undefined, image: same ? csel.image : undefined,
        // Drawn by the page's script: how many of its kind it shows, this one alone or all of them, one piece of words.
        drawn: m.drawn && typeof m.drawn === 'object' ? { kinds: Number(m.drawn.kinds) || 0, one: !!m.drawn.one, write: !!m.drawn.write, el: String(m.drawn.el || ''), bare: !!m.drawn.bare } : null,
        group,
      };
      // A record's own page is that record's to lay out: an edit there is of this one record unless said otherwise.
      // Known as the element is selected, before the drag that may come with the same press is saved.
      if (!same && !rescoped) onlyThisPage = !!m.own;
      if (!same) canvasAsking(false);
      fillBar();
      cbar.hidden = false;
      placeBar();
      // Pressed on something written in the file that the canvas could not read: what it took instead, and why.
      if (m.hidden === true) canvasWhy(HIDDEN_WHY, '', tr('不能单独选中', 'Cannot be selected on its own'));
      // A drag that comes with the same press waits for this when it is of a drawn element (`canvasStep`).
      csel.info = canvasInfo();
      // A right click asks what can be done with it.
      if (m.menu && typeof m.menu === 'object') openCtx(Number(m.menu.x) || 0, Number(m.menu.y) || 0);
      else closeCtx();
    } else if (m.type === 'hc:measured' && csel && m.src === csel.src) {
      csel.style = m.style || csel.style;
      if (m.rect) csel.rect = m.rect;
      fillInsp();
      placeBar();
    } else if (m.type === 'hc:open' && m.what === 'image' && csel && m.src === csel.src) {
      openImageEditor();
    } else if (m.type === 'hc:rect' && csel && m.rect) {
      // The page scrolled or the element moved under an open menu: the menu is no longer beside it.
      if (ctx && !ctx.hidden && (Math.abs(m.rect.x - csel.rect.x) > 1 || Math.abs(m.rect.y - csel.rect.y) > 1)) closeCtx();
      csel.rect = m.rect;
      placeBar();
    } else if (m.type === 'hc:deselect' || m.type === 'hc:navigated' || m.type === 'hc:ready') {
      closeBar();
      // A page (re)loaded: the bar closes; the line of edits stays, each step taken back on the server by its entry.
      if (m.type === 'hc:ready') {
        // A copy that was not put in its place as the page came back waits no more.
        if (!placing) joining = null;
        // What was copied is found by where it is in its file: only its own copy leaves that as it was.
        copied = keepCopied;
        keepCopied = null;
        handEdited = false;
      }
    } else if (m.type === 'hc:move' && typeof m.src === 'string') {
      // Where things sit is an edit of the width being looked at; several moved together are one step.
      const also = (Array.isArray(m.also) ? m.also : []).filter((a) => a && typeof a.src === 'string').slice(0, 200);
      canvasMoves([{ src: m.src, tag: typeof m.tag === 'string' ? m.tag : '', x: m.x, y: m.y }, ...also.map((a) => ({ src: a.src, tag: String(a.tag || ''), x: a.x, y: a.y }))]);
      if (Object.hasOwn(NOT_COPIED, m.alt)) barNote(NOT_COPIED[m.alt]());
    } else if (m.type === 'hc:dup' && typeof m.src === 'string') {
      // Alt-dragged: a copy where it was let go, the original where it was; the copy is placed once the page is
      // back, and that place is one step with the copy.
      canvasSave('/admin/canvas/element', { src: m.src, tag: String(m.tag || ''), action: 'duplicate' })
        .then((out) => {
          closeBar();
          if (typeof out.src === 'string') {
            placing = { src: out.src, x: Number(m.x) || 0, y: Number(m.y) || 0, sx: Number(m.sx) || 0, sy: Number(m.sy) || 0 };
            joining = { src: out.src, entry: out.entry };
          }
          reloadFrames();
        })
        .catch((err) => toast(tr('没复制成', 'Not copied'), err.message, true));
    } else if (m.type === 'hc:key' && m.key === 'tier' && WIDTHS[m.n]) {
      $(`a[data-w="${WIDTHS[m.n]}"]`)?.click();
    } else if (m.type === 'hc:resize' && typeof m.src === 'string') {
      const edits = [];
      if (m.w != null) edits.push({ tier: width(), prop: 'width', value: `${Number(m.w)}px` });
      if (m.h != null) edits.push({ tier: width(), prop: 'height', value: `${Number(m.h)}px` });
      edits.push({ tier: width(), prop: 'translate', value: `${Number(m.x) || 0}px ${Number(m.y) || 0}px` });
      // A size is the one resized: the others selected with it keep theirs.
      canvasStep(m.src, edits, { alone: true });
    } else if (m.type === 'hc:key' && (m.key === 'undo' || m.key === 'redo')) {
      walk(m.key === 'redo' ? 1 : -1, true);
    } else if (m.type === 'hc:key' && csel) {
      if (m.key === 'delete') canvasElement('remove');
      else if (m.key === 'duplicate') canvasElement('duplicate');
      else if (m.key === 'forward' || m.key === 'backward') canvasLayer(m.key === 'forward' ? 1 : -1);
      // Copied, it can be pasted until the page's elements move; pasted, a copy of it is made beside it.
      else if (m.key === 'copy') copied = { src: csel.src, tag: csel.tag, at: pageAddress() };
      else if (m.key === 'paste' && copied && copied.at === pageAddress()) {
        const kept = copied;
        canvasSave('/admin/canvas/element', { src: kept.src, tag: kept.tag, action: 'duplicate' })
          .then((out) => {
            closeBar();
            keepCopied = kept;
            reloadFrames(out.src);
          })
          .catch((err) => toast(tr('没贴上', 'Not pasted'), err.message, true));
      }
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
      // One step: a look is taken back with one undo.
      if (csel) await canvasStep(csel.src, Object.entries(PRESETS[b.dataset.cPreset]).map(([prop, value]) => ({ tier: canvasTier(), prop, value })));
    });
  }
  $('[data-c-up]', cbar).addEventListener('click', () => { if (csel?.path.length) post({ type: 'hc:choose', src: csel.path[0].src }); });
  $('[data-c-panel]', cbar).addEventListener('click', () => showInsp(!inspOn));
  // Several selected: lined up by their edges or middles, measured in the preview.
  for (const b of $$('[data-c-arrange]', cbar)) {
    b.addEventListener('click', () => {
      b.closest('details')?.removeAttribute('open');
      post({ type: 'hc:align', how: b.dataset.cArrange });
    });
  }
  // A menu of the bar opens where there is room for it: upwards near the foot of the preview.
  for (const d of $$('.cmenu', cbar)) {
    d.addEventListener('toggle', () => {
      const pop = $('.cpop', d);
      pop.classList.remove('up', 'end');
      if (!d.open) return;
      const box = pop.getBoundingClientRect(), st = stage.getBoundingClientRect();
      if (box.bottom > st.bottom - 8 && box.top - box.height - 44 > st.top) pop.classList.add('up');
      if (box.right > st.right - 8) pop.classList.add('end');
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
  $('[data-c-kind]', cbar).addEventListener('click', () => { if (csel?.drawn) post({ type: 'hc:scope', one: !csel.drawn.one }); });
  $('[data-c-reset]', cbar).addEventListener('click', async () => {
    if (!csel) return;
    const { src } = csel;
    try {
      await canvasSave('/admin/canvas/reset', { src, tier: width(), page: pageAddress() });
      reloadFrames(src);
    } catch (err) {
      toast(tr('没恢复成', 'Not reset'), err.message, true);
    }
  });
  const cfile = $('[data-c-file]', cbar);
  $('[data-c-image]', cbar).addEventListener('click', (e) => { e.currentTarget.closest('details').removeAttribute('open'); cfile.click(); });
  $('[data-c-crop]', cbar).addEventListener('click', (e) => { e.currentTarget.closest('details').removeAttribute('open'); openImageEditor(); });
  $('[data-c-library]', cbar).addEventListener('click', (e) => { e.currentTarget.closest('details').removeAttribute('open'); replaceFromLibrary(); });
  cfile.addEventListener('change', async () => {
    const file = cfile.files[0];
    cfile.value = '';
    if (!file || !csel) return;
    const { src } = csel;
    try {
      await canvasImage(src, 'replace', file, csel.tag);
      closeBar();
      reloadFrames(src);
    } catch (err) {
      toast(tr('图片没换成', 'Image not replaced'), err.message, true);
    }
  });
  const saveLink = async () => {
    if (!csel) return;
    const { src } = csel;
    try {
      await canvasSave('/admin/canvas/link', { src, tag: csel.tag, href: $('[data-c-href]', cbar).value });
      $('[data-c-linkmenu]', cbar).removeAttribute('open');
      closeBar();
      reloadFrames(src);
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
  for (const b of $$('[data-c-move]', stage)) b.addEventListener('click', () => canvasElement(b.dataset.cMove));
  $('[data-c-copy]', cbar).addEventListener('click', () => canvasElement('duplicate'));
  $('[data-c-remove]', cbar).addEventListener('click', () => canvasElement('remove'));
  for (const b of $$('[data-c-layer]', stage)) b.addEventListener('click', () => canvasLayer(Number(b.dataset.cLayer)));
  $('[data-c-hide]', stage).addEventListener('click', canvasHide);
  $('[data-c-ai]', cbar).addEventListener('click', canvasAsk);
  // What is written in the bar goes to the assistant as a message about this element, as if written in the chat.
  $('[data-c-askform]', cbar).addEventListener('submit', (e) => {
    e.preventDefault();
    const text = $('[data-c-askinput]', cbar).value.trim();
    if (!text || !csel || !ask || !composer) return;
    canvasAttach();
    ask.value = text;
    fitAsk();
    canvasAsking(false);
    composer.requestSubmit();
  });
  $('[data-c-askinput]', cbar).addEventListener('keydown', (e) => {
    if (e.key !== 'Escape') return;
    e.preventDefault();
    e.stopPropagation();
    canvasAsking(false);
  });
  // The canvas's keys, pressed with the keyboard in the admin (a press on the bar leaves it there): they act on the
  // canvas, as pressed in it. Enter, Space and Tab stay the admin's, for its buttons.
  const CANVAS_KEY = /^(Arrow(Up|Down|Left|Right)|Delete|Backspace|Escape)$/;
  const CANVAS_MOD = /^[dDcCaA[\]]$/;
  // Whether a menu of the admin was open as the key came, before its own listener closes it: that Escape is the menu's.
  let menuOpen = false;
  document.addEventListener('keydown', () => { menuOpen = !!document.querySelector('details[data-menu][open], [aria-expanded="true"]'); }, true);
  document.addEventListener('keydown', (e) => {
    const typing = e.target.closest?.('input, textarea, select, [contenteditable], dialog');
    const mod = e.metaKey || e.ctrlKey;
    if (typing || e.defaultPrevented) return;
    if (mod && e.key.toLowerCase() === 'z') {
      e.preventDefault();
      walk(e.shiftKey ? 1 : -1, true);
    } else if (!mod && !e.altKey && /^[123]$/.test(e.key) && stage) {
      $(`a[data-w="${WIDTHS[Number(e.key) - 1]}"]`)?.click();
    } else if (csel && !(e.key === 'Escape' && menuOpen) && (mod ? CANVAS_MOD.test(e.key) && !String(getSelection()).trim() : CANVAS_KEY.test(e.key))) {
      e.preventDefault();
      post({ type: 'hc:keydown', key: e.key, shift: e.shiftKey, alt: e.altKey, meta: e.metaKey, ctrl: e.ctrlKey });
    }
  });
}

// ---------- the style panel: all of how the selected element looks, beside the preview ----------
// The bar over an element has what is reached for most; the panel has the rest, each as a number or a choice:
// where it is and how large, the room in and around it, its type, fill, border and effects, and for a picture how
// it fills its box. It shows what the preview measured (`csel.style`), and every change goes the way the bar's
// do: shown at once, saved as a draft, taken back with undo.

const insp = $('[data-insp]');
let inspOn = false;
let scrubbing = null; // the number field whose label is being dragged: the panel does not write over it meanwhile
try {
  inspOn = sessionStorage.getItem('hc-insp') === '1';
} catch {
  // Not kept: it opens closed.
}
let copied = null; // the element copied with the keyboard: {src, tag, at}
let keepCopied = null; // kept over the one reload its own paste causes

const CAMEL = (prop) => prop.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
const num = (v) => {
  const n = parseFloat(v);
  return Number.isFinite(n) ? Math.round(n * 100) / 100 : null;
};
const TAG_NAMES = {
  h1: ['大标题', 'Heading'], h2: ['标题', 'Heading'], h3: ['小标题', 'Subheading'], h4: ['小标题', 'Subheading'], p: ['文字', 'Text'], a: ['链接', 'Link'], img: ['图片', 'Picture'], button: ['按钮', 'Button'],
  section: ['一节', 'Section'], header: ['页头', 'Header'], footer: ['页脚', 'Footer'], nav: ['导航', 'Navigation'], main: ['主体', 'Main'], article: ['文章', 'Article'], ul: ['列表', 'List'], ol: ['列表', 'List'],
  li: ['列表项', 'List item'], blockquote: ['引用', 'Quote'], hr: ['线', 'Line'], div: ['区块', 'Block'], span: ['文字', 'Text'], form: ['表单', 'Form'], figure: ['图', 'Figure'], video: ['视频', 'Video'], svg: ['图形', 'Graphic'],
};
const tagName = (tag) => (TAG_NAMES[tag] ? tr(...TAG_NAMES[tag]) : tag);
const FILTER_ORDER = ['brightness', 'contrast', 'saturate', 'grayscale', 'blur'];

/** What a computed `filter` is made of: {brightness: 1.2, blur: 4, …}. */
function filterParts(value) {
  const out = {};
  for (const m of String(value || '').matchAll(/([a-z-]+)\(([-\d.]+)[a-z%]*\)/g)) out[m[1]] = Number(m[2]);
  return out;
}

/** The two ends and the angle of a computed gradient, or null when the background is not one. */
function gradientParts(value) {
  const m = /^linear-gradient\((.*)\)$/.exec(String(value || '').trim());
  if (!m) return null;
  const colors = m[1].match(/rgba?\([^)]*\)|#[0-9a-f]{3,8}/gi) || [];
  if (colors.length < 2) return null;
  const angle = /(-?[\d.]+)deg/.exec(m[1]);
  return { a: hex(colors[0]), b: hex(colors[colors.length - 1]), angle: angle ? Number(angle[1]) : 180 };
}

const clear = (rgb) => /^rgba\(.*,\s*0\)$|^transparent$/.test(String(rgb).trim());

/** Shows or hides the panel beside the preview, which gives it its room. */
function showInsp(on) {
  if (!insp) return;
  inspOn = !!on;
  try {
    sessionStorage.setItem('hc-insp', inspOn ? '1' : '0');
  } catch {
    // Not kept.
  }
  animate(() => {
    insp.hidden = !inspOn;
    stage.classList.toggle('insp-open', inspOn);
    cbar?.querySelector('[data-c-panel]')?.setAttribute('aria-pressed', String(inspOn));
    fitFrames();
    fillInsp();
  }, 'vt-width');
}

/** Fills the panel from the selected element. A field being typed in is left as it is. */
function fillInsp() {
  if (!insp || insp.hidden) return;
  insp.classList.toggle('none', !csel);
  $('[data-i-name]', insp).textContent = csel ? tagName(csel.tag) : tr('样式', 'Style');
  $('[data-i-text]', insp).textContent = csel ? csel.text.slice(0, 40) : tr('在页面上点一个元素，这里就是它的样子。', 'Click an element on the page to see how it looks here.');
  const path = $('[data-i-path]', insp);
  path.replaceChildren();
  path.hidden = !csel?.path.length;
  if (!csel) return;
  // From the page inwards, to the element itself.
  for (const p of [...csel.path].reverse()) {
    const b = document.createElement('button');
    b.type = 'button';
    b.textContent = tagName(p.tag);
    b.addEventListener('click', () => post({ type: 'hc:choose', src: p.src }));
    path.append(b);
  }
  const here = document.createElement('span');
  here.textContent = tagName(csel.tag);
  path.append(here);

  const s = csel.style;
  const busy = (el) => document.activeElement === el || el === scrubbing;
  const size = num(s.fontSize) || 16;
  // Type is set on what holds words, and on a block for all the words in it; a picture or a line has none.
  const shows = { text: !/^(img|hr|video|audio|svg|iframe|canvas|input|select|textarea)$/.test(csel.tag), img: csel.tag === 'img', gap: /grid|flex/.test(s.display || '') };
  for (const el of $$('[data-i-if]', insp)) el.hidden = !shows[el.dataset.iIf];

  const [tx, ty] = String(s.translate || '').split(' ').map((v) => num(v) || 0);
  for (const el of $$('[data-i-pos]', insp)) if (!busy(el)) el.value = el.dataset.iPos === 'x' ? tx || 0 : ty || 0;
  for (const el of $$('[data-i-num]', insp)) {
    if (busy(el)) continue;
    const prop = el.dataset.iNum;
    let v = prop === 'width' ? Math.round(csel.rect.w || 0) : prop === 'height' ? Math.round(csel.rect.h || 0) : num(s[el.dataset.from || CAMEL(prop)]);
    // A line height and a letter spacing are told as so many times the size of the type.
    if (el.dataset.ratio && v != null) v = Math.round((v / size) * 100) / 100;
    el.value = v == null ? '' : v;
    el.placeholder = v == null ? tr('自动', 'auto') : '';
  }
  for (const el of $$('[data-i-pct]', insp)) if (!busy(el)) el.value = Math.round((num(s[CAMEL(el.dataset.iPct)]) ?? 1) * 100);
  const squash = (f) => String(f || '').replace(/["'\s]/g, '').toLowerCase();
  const font = $('[data-i-font]', insp);
  font.value = [...font.options].find((o) => o.value && squash(o.value) === squash(s.fontFamily))?.value || '';
  for (const el of $$('[data-i-select]', insp)) {
    const want = Number(s[CAMEL(el.dataset.iSelect)]) || 400;
    el.value = [...el.options].map((o) => o.value).reduce((best, v) => (Math.abs(v - want) < Math.abs(best - want) ? v : best));
  }
  for (const el of $$('[data-i-color]', insp)) {
    const v = s[el.dataset.from || CAMEL(el.dataset.iColor)];
    if (!busy(el)) el.value = hex(v);
    const out = $(`[data-i-hex="${el.dataset.iColor}"]`, insp);
    if (out) out.textContent = clear(v) ? tr('无', 'none') : hex(v).toUpperCase();
  }
  const grad = gradientParts(s.backgroundImage);
  for (const el of $$('[data-i-grad]', insp)) {
    if (busy(el)) continue;
    const k = el.dataset.iGrad;
    el.value = grad ? grad[k] : k === 'angle' ? 135 : k === 'a' ? hex(s.backgroundColor) : '#ffffff';
  }
  insp.classList.toggle('has-grad', !!grad);
  const filters = filterParts(s.filter);
  for (const el of $$('[data-i-filter]', insp)) if (!busy(el)) el.value = filters[el.dataset.iFilter] ?? el.dataset.none;
  for (const el of $$('[data-i-check]', insp)) el.checked = s[el.dataset.iCheck === 'overflow' ? 'overflowX' : CAMEL(el.dataset.iCheck)] === el.dataset.on;
  const shadow = String(s.boxShadow || 'none');
  const now = {
    'text-align': s.textAlign === 'start' ? 'left' : s.textAlign === 'end' ? 'right' : s.textAlign,
    'border-style': ['dashed', 'dotted'].includes(s.borderTopStyle) ? s.borderTopStyle : '',
    'box-shadow': shadow === 'none' ? 'none' : / 1px 3px/.test(shadow) ? '0 1px 3px rgba(16,16,24,.12)' : / 8px 24px/.test(shadow) ? '0 8px 24px -8px rgba(16,16,24,.25)' : / 24px 48px/.test(shadow) ? '0 24px 48px -16px rgba(16,16,24,.35)' : null,
    'font-style': s.fontStyle,
    'text-decoration-line': String(s.textDecorationLine || '').split(' ')[0],
    'object-fit': s.objectFit,
    'object-position': s.objectPosition,
    'aspect-ratio': /^auto/.test(s.aspectRatio || 'auto') ? '' : s.aspectRatio,
    'background-image': grad ? `linear-gradient(${grad.angle}deg,${grad.a},${grad.b})` : null,
  };
  for (const b of $$('[data-i-set]', insp)) b.setAttribute('aria-pressed', String(now[b.dataset.iSet] === b.dataset.v));
  paintRanges(insp);
  const alt = $('[data-i-alt]', insp);
  // What a picture taken from data says of itself is kept with the data.
  alt.closest('label').hidden = typeof csel.alt !== 'string';
  if (!busy(alt)) alt.value = csel.alt || '';
}

/** Moves the selected element one layer up or down, at the width being looked at. */
function canvasLayer(by) {
  if (!csel) return;
  const z = Math.max(-50, Math.min(50, (parseInt(csel.style.zIndex, 10) || 0) + by));
  csel.style.zIndex = String(z);
  canvasStep(csel.src, [{ tier: width(), prop: 'z-index', value: String(z) }]);
}

function canvasHide() {
  if (!csel) return;
  canvasStep(csel.src, [{ tier: width(), prop: 'display', value: 'none' }]);
  closeBar();
}

/** Hands the selected element to the chat: what is asked next is asked about it. */
function canvasAttach() {
  // A drawn element: its template element, and the selector from there.
  const at = csel.src.indexOf(' ');
  const selector = at < 0 ? `[data-hc-src="${csel.src}"]` : `[data-hc-src="${csel.src.slice(0, at)}"] ${csel.src.slice(at + 1)}`;
  picked = [{ path: page.path || '/', selector, text: csel.text, change: null }];
  renderChips();
}

/** Shows the bar as one line to write on (`on`), or as its buttons again. */
function canvasAsking(on) {
  const row = cbar && $('[data-c-askform]', cbar);
  if (!row || row.hidden === !on) return;
  cbar.classList.toggle('asking', on);
  row.hidden = !on;
  $('[data-c-askwhy]', row).hidden = true;
  // The bar is another size now: it is measured again where it is put.
  barSize = null;
  placeBar();
  const input = $('[data-c-askinput]', row);
  if (on) {
    input.value = '';
    input.focus({ preventScroll: true });
  }
}

/** Says in the bar why the words of a drawn element cannot change here (`why`: its head, up to the colon, is shown;
 * all of it on hover), with the edit written for the assistant, sent from the bar. */
function canvasWhy(why, text, title = tr('文字没改成', 'Text not changed')) {
  if (!csel || !cbar || !ask || ask.disabled) return toast(title, why, true);
  canvasAsking(true);
  const head = $('[data-c-askwhy]', cbar), at = why.search(/[：:]/);
  head.textContent = at > 0 ? why.slice(0, at) : why;
  head.title = why;
  head.hidden = false;
  const input = $('[data-c-askinput]', cbar);
  input.value = text;
  input.setSelectionRange(text.length, text.length);
  barSize = null;
  placeBar();
}

/** Asks the assistant about the selected element. Where it can answer now, the question is written right at the
 * element, in the bar, and sent from there; else the chat is opened with the element attached. */
function canvasAsk() {
  if (!csel) return;
  if (ask && !ask.disabled && !ask.value.trim() && $('[data-c-askform]', cbar)) return canvasAsking(true);
  canvasAttach();
  if (mode() === 'mini') setMode('floating', true);
  else ask?.focus();
}

if (insp && cbar && frame) {
  keysBack(insp);
  if (inspOn) {
    insp.hidden = false;
    stage.classList.add('insp-open');
    fitFrames();
    fillInsp();
  }
  $('[data-i-close]', insp).addEventListener('click', () => showInsp(false));
  // Where it is and how large it is are of the width being looked at; the rest is of every width unless the
  // bar says this one only.
  const OWN = new Set(['width', 'height', 'translate', 'aspect-ratio']);
  const put = (prop, value) => {
    if (!csel) return;
    return canvasStep(csel.src, [{ tier: OWN.has(prop) ? width() : canvasTier(), prop, value }]);
  };
  for (const el of $$('[data-i-num]', insp)) {
    el.addEventListener('change', () => {
      const v = el.value.trim();
      put(el.dataset.iNum, v === '' ? '' : `${Number(v)}${el.dataset.unit}`);
    });
  }
  for (const el of $$('[data-i-pos]', insp)) {
    el.addEventListener('change', () => {
      const [x, y] = $$('[data-i-pos]', insp).map((i) => Math.round(Number(i.value) || 0));
      put('translate', x || y ? `${x}px ${y}px` : '');
    });
  }
  for (const el of $$('[data-i-pct]', insp)) {
    el.addEventListener('change', () => {
      const n = Math.max(0, Math.min(100, Number(el.value)));
      put(el.dataset.iPct, n >= 100 ? '' : String(n / 100));
    });
  }
  // A number field's label scrubs it: dragged sideways, the value follows (a step every 2 px, ten with Shift), the
  // preview shows each one and it is saved once, when the pointer lets go.
  for (const label of $$('.inum > span', insp)) {
    const input = label.parentElement.querySelector('input[type="number"]');
    if (!input) continue;
    label.classList.add('scrub');
    label.addEventListener('pointerdown', (e) => {
      if (e.button !== 0 || !csel || input.disabled) return;
      e.preventDefault();
      label.setPointerCapture(e.pointerId);
      const step = Number(input.step) || 1, from = Number(input.value) || 0, x0 = e.clientX;
      const lo = input.min === '' ? -Infinity : Number(input.min), hi = input.max === '' ? Infinity : Number(input.max);
      const src = csel.src;
      let moved = false;
      scrubbing = input;
      const move = (m) => {
        const v = Math.min(hi, Math.max(lo, from + Math.round((m.clientX - x0) / 2) * step * (m.shiftKey ? 10 : 1)));
        const text = String(Math.round(v * 1000) / 1000);
        if (text === input.value) return;
        moved = true;
        input.value = text;
        const d = input.dataset;
        if (d.iNum) post({ type: 'hc:style', src, prop: d.iNum, value: `${text}${d.unit}` });
        else if (d.iPos) post({ type: 'hc:style', src, prop: 'translate', value: $$('[data-i-pos]', insp).map((i) => `${Number(i.value) || 0}px`).join(' ') });
        else if (d.iPct) post({ type: 'hc:style', src, prop: d.iPct, value: String(Number(text) / 100) });
      };
      const up = () => {
        label.removeEventListener('pointermove', move);
        label.removeEventListener('pointerup', up);
        label.removeEventListener('pointercancel', up);
        scrubbing = null;
        if (moved && csel?.src === src) input.dispatchEvent(new Event('change', { bubbles: true }));
      };
      label.addEventListener('pointermove', move);
      label.addEventListener('pointerup', up);
      label.addEventListener('pointercancel', up);
    });
  }
  $('[data-i-font]', insp).addEventListener('change', (e) => put('font-family', e.target.value));
  for (const el of $$('[data-i-select]', insp)) el.addEventListener('change', () => put(el.dataset.iSelect, el.value));
  for (const el of $$('[data-i-color]', insp)) {
    // Shown as the colour is dragged over, saved when it is chosen.
    el.addEventListener('input', () => { if (csel) post({ type: 'hc:style', src: csel.src, prop: el.dataset.iColor, value: el.value }); });
    el.addEventListener('change', () => put(el.dataset.iColor, el.value));
  }
  for (const b of $$('[data-i-clear]', insp)) b.addEventListener('click', () => put(b.dataset.iClear, b.dataset.iClear === 'background-color' ? 'transparent' : 'none'));
  const gradient = () => {
    const v = Object.fromEntries($$('[data-i-grad]', insp).map((i) => [i.dataset.iGrad, i.value]));
    return `linear-gradient(${Math.max(-360, Math.min(360, Number(v.angle) || 0))}deg,${v.a},${v.b})`;
  };
  for (const el of $$('[data-i-grad]', insp)) {
    el.addEventListener('input', () => { if (csel) post({ type: 'hc:style', src: csel.src, prop: 'background-image', value: gradient() }); });
    el.addEventListener('change', () => put('background-image', gradient()));
  }
  const filter = () => {
    const parts = Object.fromEntries($$('[data-i-filter]', insp).filter((i) => !i.closest('[hidden]')).map((i) => [i.dataset.iFilter, i]));
    return FILTER_ORDER.filter((k) => parts[k] && parts[k].value !== parts[k].dataset.none).map((k) => `${k}(${Number(parts[k].value)}${parts[k].dataset.unit})`).join(' ');
  };
  for (const el of $$('[data-i-filter]', insp)) {
    el.addEventListener('input', () => { if (csel) post({ type: 'hc:style', src: csel.src, prop: 'filter', value: filter() || 'none' }); });
    el.addEventListener('change', () => put('filter', filter()));
  }
  for (const el of $$('[data-i-check]', insp)) el.addEventListener('change', () => put(el.dataset.iCheck, el.checked ? el.dataset.on : ''));
  for (const b of $$('[data-i-set]', insp)) {
    b.addEventListener('click', () => {
      if (!csel) return;
      const prop = b.dataset.iSet;
      const v = b.dataset.v;
      // A picture given proportions keeps them: its height follows its width, and it is cut to fit, not squeezed.
      if (prop === 'aspect-ratio') {
        const edits = [{ tier: width(), prop, value: v }, { tier: width(), prop: 'height', value: v ? 'auto' : '' }];
        if (v && (csel.style.objectFit || 'fill') === 'fill') edits.push({ tier: canvasTier(), prop: 'object-fit', value: 'cover' });
        return canvasStep(csel.src, edits);
      }
      // Pressed again, a choice that can be taken back is: slant and underline go back to plain (`data-off`).
      const on = b.getAttribute('aria-pressed') === 'true';
      put(prop, on && b.dataset.off ? b.dataset.off : on && !['text-align', 'box-shadow', 'object-fit', 'border-style'].includes(prop) ? '' : v);
    });
  }
  const alt = $('[data-i-alt]', insp);
  alt.addEventListener('change', async () => {
    if (!csel || alt.value.trim() === (csel.alt || '')) return;
    try {
      await canvasSave('/admin/canvas/alt', { src: csel.src, alt: alt.value });
      csel.alt = alt.value.trim();
      // Positions in the file are as they were: nothing to load again.
    } catch (err) {
      toast(tr('说明没存上', 'Description not saved'), err.message, true);
    }
  });
  for (const b of $$('[data-i-do]', insp)) b.addEventListener('click', () => (b.dataset.iDo === 'crop' ? openImageEditor() : replaceFromLibrary()));
  // A number is stepped with the arrow keys as any is; held with Shift it goes by ten.
  insp.addEventListener('keydown', (e) => {
    const el = e.target;
    if (!(el instanceof HTMLInputElement) || el.type !== 'number' || !e.shiftKey || !/^Arrow(Up|Down)$/.test(e.key)) return;
    e.preventDefault();
    const step = (Number(el.step) || 1) * 10;
    el.value = String(Math.round(((Number(el.value) || 0) + (e.key === 'ArrowUp' ? step : -step)) * 100) / 100);
    el.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

// ---------- the menu a right click opens over an element ----------

const ctx = $('[data-ctxmenu]');

function closeCtx() {
  if (ctx) ctx.hidden = true;
}

/** Opens the menu at a point of the preview (`x`, `y` as the frame counts them). */
function openCtx(x, y) {
  if (!ctx || !csel || !frame) return;
  const text = !csel.child && csel.tag !== 'img';
  const shows = { write: text, crop: csel.tag === 'img', library: csel.tag === 'img', up: csel.path.length > 0, ai: hasModel };
  // Drawn by the page's script: its words when they are one piece, its look; nothing that rewrites where it is.
  if (csel.drawn) Object.assign(shows, { write: csel.drawn.write, crop: false, library: false, duplicate: false, earlier: false, later: false, remove: false });
  for (const b of $$('[data-ctx-do]', ctx)) b.hidden = b.dataset.ctxDo in shows && !shows[b.dataset.ctxDo];
  ctx.hidden = false;
  const fr = frame.getBoundingClientRect(), st = stage.getBoundingClientRect();
  const w = ctx.offsetWidth, h = ctx.offsetHeight;
  const left = Math.max(8, Math.min(fr.left - st.left + x * frameScale, st.width - w - 8));
  const top = Math.max(8, Math.min(fr.top - st.top + y * frameScale, st.height - h - 8));
  ctx.style.left = `${Math.round(left)}px`;
  ctx.style.top = `${Math.round(top)}px`;
  // The keyboard is the menu's from here: the arrows go through it, Esc closes it.
  ctx.focus({ preventScroll: true });
}

if (ctx && cbar) {
  const DO = {
    write: () => post({ type: 'hc:write', src: csel.src }),
    crop: () => openImageEditor(),
    library: () => replaceFromLibrary(),
    ai: canvasAsk,
    up: () => post({ type: 'hc:choose', src: csel.path[0].src }),
    duplicate: () => canvasElement('duplicate'),
    panel: () => showInsp(true),
    forward: () => canvasLayer(1),
    backward: () => canvasLayer(-1),
    earlier: () => canvasElement('earlier'),
    later: () => canvasElement('later'),
    hide: canvasHide,
    remove: () => canvasElement('remove'),
  };
  ctx.addEventListener('click', (e) => {
    const b = e.target.closest('[data-ctx-do]');
    if (!b || !csel) return;
    closeCtx();
    DO[b.dataset.ctxDo]?.();
  });
  ctx.addEventListener('keydown', (e) => {
    const items = $$('[data-ctx-do]:not([hidden])', ctx);
    const i = items.indexOf(document.activeElement);
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      items[(i + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length]?.focus();
    } else if (e.key === 'Escape') {
      e.stopPropagation();
      closeCtx();
    }
  });
  document.addEventListener('pointerdown', (e) => { if (!ctx.hidden && !ctx.contains(e.target)) closeCtx(); });
  // A press on the page closes it too: the page says so (a right click there gives the page the keyboard, so
  // where the keyboard is says nothing).
  onFrame((m) => {
    if (m.type === 'hc:down') {
      closeCtx();
      for (const d of $$('details[data-menu][open]')) d.removeAttribute('open');
    }
  });
}

// ---------- sheets: the library of pictures, a piece of code, a picture being cropped ----------

for (const d of $$('dialog.dlg')) {
  d.addEventListener('click', (e) => {
    // A press on the dimmed page around the sheet closes it, as its own close button does.
    if (e.target === d || e.target.closest('[data-close]')) d.close();
  });
}

/** Lets the person choose a picture of the library, or send a new one: `{url}`, a File, or null. */
function openLibrary() {
  const d = $('[data-lib]');
  if (!d) return Promise.resolve(null);
  const grid = $('[data-lib-grid]', d), empty = $('[data-lib-empty]', d), file = $('[data-lib-file]', d);
  grid.replaceChildren();
  empty.hidden = true;
  d.showModal();
  return new Promise((resolve) => {
    let chosen = null;
    const done = (v) => { chosen = v; d.close(); };
    fetch('/admin/canvas/library', { credentials: 'same-origin' })
      .then((res) => (res.ok ? res.json() : { files: [] }))
      .then(({ files }) => {
        empty.hidden = files.length > 0;
        for (const f of files) {
          const b = document.createElement('button');
          b.type = 'button';
          const img = document.createElement('img');
          img.loading = 'lazy';
          img.alt = '';
          img.src = `${f.url}?w=384`;
          b.append(img);
          if (f.width) {
            const size = document.createElement('span');
            size.textContent = `${f.width} × ${f.height}`;
            b.append(size);
          }
          b.addEventListener('click', () => done({ url: f.url }));
          grid.append(b);
        }
      })
      .catch(() => { empty.hidden = false; });
    file.onchange = () => {
      const f = file.files[0] || null;
      file.value = '';
      if (f) done(f);
    };
    d.addEventListener('close', () => resolve(chosen), { once: true });
  });
}

/** Puts a picture of the library in place of the selected one. */
async function replaceFromLibrary() {
  const sel = csel;
  if (!sel) return;
  const pic = await openLibrary();
  if (!pic) return;
  try {
    await canvasImage(sel.src, 'replace', pic, sel.tag);
    closeBar();
    reloadFrames(sel.src);
  } catch (err) {
    toast(tr('图片没换成', 'Image not replaced'), err.message, true);
  }
}

// The picture being cropped: drawn upright as it was turned and flipped, with a box over it that says what is
// kept. What is kept is drawn again at the picture's own size, with the adjustments, and sent as a new picture in
// place of the old one: the old one stays in the library.
const imged = $('[data-imged]');
let editingImage = null; // {src, tag, img, turn, flipH, flipV, adjust, crop, ratio, scale}

function openImageEditor() {
  const sel = csel;
  if (!imged || !sel || sel.tag !== 'img' || !sel.img?.src) return;
  // The whole picture, not the size the page asked for.
  let from = sel.img.src;
  if (from.startsWith('/uploads/')) from = from.split('?')[0];
  const img = new Image();
  img.onload = () => {
    editingImage = { src: sel.src, tag: sel.tag, png: /\.(png|webp|gif)(\?|$)/i.test(from), img, turn: 0, flipH: false, flipV: false, adjust: { brightness: 1, contrast: 1, saturate: 1 }, crop: null, ratio: '' };
    for (const r of $$('[data-adjust]', imged)) r.value = '1';
    paintRanges(imged);
    for (const b of $$('[data-ratio]', imged)) b.setAttribute('aria-pressed', String(b.dataset.ratio === ''));
    imged.showModal();
    drawEditor(true);
  };
  img.onerror = () => toast(tr('这张图片打不开', 'This picture cannot be opened'), tr('它不在这个网站自己的文件里，裁不了：先把它存下来再传上来。', 'It is not one of this site’s own files, so it cannot be cropped here: save it and upload it first.'), true);
  img.src = from;
}

/** The picture's size as it stands after being turned. */
function editorSize(e = editingImage) {
  const side = e.turn % 2 === 1;
  return { w: side ? e.img.naturalHeight : e.img.naturalWidth, h: side ? e.img.naturalWidth : e.img.naturalHeight };
}

/** Draws the turned and flipped picture into a canvas `w` wide and `h` high (the whole of it). */
function paintTurned(c, w, h, e = editingImage) {
  const g = c.getContext('2d');
  g.save();
  g.translate(w / 2, h / 2);
  g.rotate((e.turn * Math.PI) / 2);
  g.scale(e.flipH ? -1 : 1, e.flipV ? -1 : 1);
  const side = e.turn % 2 === 1;
  const dw = side ? h : w, dh = side ? w : h;
  g.drawImage(e.img, -dw / 2, -dh / 2, dw, dh);
  g.restore();
}

function drawEditor(fresh) {
  const e = editingImage;
  if (!e) return;
  const box = $('[data-imged-stage]', imged), c = $('[data-imged-canvas]', imged), crop = $('[data-crop]', imged);
  const { w, h } = editorSize();
  // As large as the sheet has room for, never larger than the picture.
  const s = Math.min(1, (box.clientWidth - 32) / w, (box.clientHeight - 32) / h);
  e.scale = s;
  c.width = Math.max(1, Math.round(w * s));
  c.height = Math.max(1, Math.round(h * s));
  paintTurned(c, c.width, c.height);
  c.style.filter = `brightness(${e.adjust.brightness}) contrast(${e.adjust.contrast}) saturate(${e.adjust.saturate})`;
  if (fresh || !e.crop) e.crop = { x: 0, y: 0, w, h };
  fitCrop();
  crop.hidden = false;
  placeCrop();
}

/** Keeps the crop inside the picture, and at the proportions chosen. */
function fitCrop(anchor = 'c') {
  const e = editingImage;
  const { w, h } = editorSize();
  const c = e.crop;
  const r = e.ratio === 'orig' ? w / h : Number(e.ratio) || 0;
  c.w = Math.max(16, Math.min(c.w, w));
  c.h = Math.max(16, Math.min(c.h, h));
  if (r) {
    const cx = c.x + c.w / 2, cy = c.y + c.h / 2;
    // The larger box of those proportions that fits in the one there is.
    if (c.w / c.h > r) c.w = c.h * r;
    else c.h = c.w / r;
    if (anchor === 'c') { c.x = cx - c.w / 2; c.y = cy - c.h / 2; }
  }
  c.x = Math.max(0, Math.min(c.x, w - c.w));
  c.y = Math.max(0, Math.min(c.y, h - c.h));
}

function placeCrop() {
  const e = editingImage;
  const c = $('[data-imged-canvas]', imged), crop = $('[data-crop]', imged);
  const s = e.scale;
  crop.style.left = `${c.offsetLeft + e.crop.x * s}px`;
  crop.style.top = `${c.offsetTop + e.crop.y * s}px`;
  crop.style.width = `${e.crop.w * s}px`;
  crop.style.height = `${e.crop.h * s}px`;
  $('[data-imged-size]', imged).textContent = `${Math.round(e.crop.w)} × ${Math.round(e.crop.h)}`;
}

if (imged) {
  const crop = $('[data-crop]', imged);
  let grip = null; // {dir, x, y, was}
  crop.addEventListener('pointerdown', (ev) => {
    if (!editingImage) return;
    ev.preventDefault();
    crop.setPointerCapture(ev.pointerId);
    grip = { dir: ev.target.dataset?.dir || 'move', x: ev.clientX, y: ev.clientY, was: { ...editingImage.crop } };
  });
  crop.addEventListener('pointermove', (ev) => {
    const e = editingImage;
    if (!grip || !e) return;
    const dx = (ev.clientX - grip.x) / e.scale, dy = (ev.clientY - grip.y) / e.scale;
    const { w, h } = editorSize();
    const was = grip.was, c = e.crop, d = grip.dir;
    if (d === 'move') {
      c.x = Math.max(0, Math.min(was.x + dx, w - c.w));
      c.y = Math.max(0, Math.min(was.y + dy, h - c.h));
    } else {
      let l = was.x, t = was.y, r = was.x + was.w, b = was.y + was.h;
      if (d.includes('w')) l = Math.max(0, Math.min(was.x + dx, r - 16));
      if (d.includes('e')) r = Math.min(w, Math.max(was.x + was.w + dx, l + 16));
      if (d.includes('n')) t = Math.max(0, Math.min(was.y + dy, b - 16));
      if (d.includes('s')) b = Math.min(h, Math.max(was.y + was.h + dy, t + 16));
      const ratio = e.ratio === 'orig' ? w / h : Number(e.ratio) || 0;
      if (ratio) {
        // The side that was pulled leads; the other follows, from the corner or the edge that stays.
        let nw = r - l, nh = b - t;
        if (d === 'n' || d === 's') nw = nh * ratio;
        else nh = nw / ratio;
        if (nw > w) { nw = w; nh = nw / ratio; }
        if (nh > h) { nh = h; nw = nh * ratio; }
        if (d.includes('w')) l = r - nw; else if (d === 'n' || d === 's') l = was.x + was.w / 2 - nw / 2;
        if (d.includes('n')) t = b - nh; else if (d === 'e' || d === 'w') t = was.y + was.h / 2 - nh / 2;
        l = Math.max(0, Math.min(l, w - nw));
        t = Math.max(0, Math.min(t, h - nh));
        r = l + nw;
        b = t + nh;
      }
      Object.assign(c, { x: l, y: t, w: r - l, h: b - t });
    }
    placeCrop();
  });
  const drop = () => { grip = null; };
  crop.addEventListener('pointerup', drop);
  crop.addEventListener('pointercancel', drop);
  for (const b of $$('[data-ratio]', imged)) {
    b.addEventListener('click', () => {
      if (!editingImage) return;
      editingImage.ratio = b.dataset.ratio;
      for (const o of $$('[data-ratio]', imged)) o.setAttribute('aria-pressed', String(o === b));
      // From the whole picture: the largest box of those proportions.
      const { w, h } = editorSize();
      editingImage.crop = { x: 0, y: 0, w, h };
      fitCrop();
      placeCrop();
    });
  }
  for (const b of $$('[data-turn]', imged)) {
    b.addEventListener('click', () => {
      if (!editingImage) return;
      editingImage.turn = (editingImage.turn + Number(b.dataset.turn) + 4) % 4;
      drawEditor(true);
    });
  }
  for (const b of $$('[data-flip]', imged)) {
    b.addEventListener('click', () => {
      const e = editingImage;
      if (!e) return;
      // Turned on its side, left and right are the picture's own top and bottom.
      const own = e.turn % 2 === 1 ? (b.dataset.flip === 'h' ? 'flipV' : 'flipH') : b.dataset.flip === 'h' ? 'flipH' : 'flipV';
      e[own] = !e[own];
      drawEditor(false);
    });
  }
  for (const r of $$('[data-adjust]', imged)) {
    r.addEventListener('input', () => {
      if (!editingImage) return;
      editingImage.adjust[r.dataset.adjust] = Number(r.value);
      $('[data-imged-canvas]', imged).style.filter = Object.entries(editingImage.adjust).map(([k, v]) => `${k}(${v})`).join(' ');
    });
  }
  $('[data-imged-reset]', imged).addEventListener('click', () => {
    const e = editingImage;
    if (!e) return;
    Object.assign(e, { turn: 0, flipH: false, flipV: false, adjust: { brightness: 1, contrast: 1, saturate: 1 }, ratio: '' });
    for (const r of $$('[data-adjust]', imged)) r.value = '1';
    paintRanges(imged);
    for (const b of $$('[data-ratio]', imged)) b.setAttribute('aria-pressed', String(b.dataset.ratio === ''));
    drawEditor(true);
  });
  window.addEventListener('resize', () => { if (imged.open) drawEditor(false); });
  imged.addEventListener('close', () => { editingImage = null; });
  $('[data-imged-ok]', imged).addEventListener('click', async (ev) => {
    const e = editingImage;
    const ok = ev.currentTarget;
    if (!e) return;
    const { w, h } = editorSize();
    const whole = document.createElement('canvas');
    // Never larger than a stored picture may be: a larger one would be made smaller as it is stored anyway.
    const k = Math.min(1, 2560 / Math.max(e.crop.w, e.crop.h));
    whole.width = Math.max(1, Math.round(w * k));
    whole.height = Math.max(1, Math.round(h * k));
    paintTurned(whole, whole.width, whole.height, e);
    const out = document.createElement('canvas');
    out.width = Math.max(1, Math.round(e.crop.w * k));
    out.height = Math.max(1, Math.round(e.crop.h * k));
    const g = out.getContext('2d');
    g.drawImage(whole, -Math.round(e.crop.x * k), -Math.round(e.crop.y * k));
    try {
      adjustPixels(g, out.width, out.height, e.adjust);
    } catch {
      return toast(tr('这张图片裁不了', 'This picture cannot be cropped'), tr('浏览器不让读它的内容（它在别的网站上）。', 'The browser will not let its content be read (it is on another site).'), true);
    }
    ok.disabled = true;
    const type = e.png ? 'image/png' : 'image/jpeg';
    const blob = await new Promise((done) => out.toBlob(done, type, 0.92));
    ok.disabled = false;
    if (!blob) return toast(tr('图片没存成', 'Picture not saved'), '', true);
    try {
      await canvasImage(e.src, 'replace', new File([blob], `edited.${e.png ? 'png' : 'jpg'}`, { type }), e.tag);
      imged.close();
      closeBar();
      reloadFrames(e.src);
    } catch (err) {
      toast(tr('图片没换成', 'Image not replaced'), err.message, true);
    }
  });
}

/** Brightness, contrast and saturation, worked into the pixels themselves: the same picture in every browser. */
function adjustPixels(g, w, h, { brightness, contrast, saturate }) {
  if (brightness === 1 && contrast === 1 && saturate === 1) return;
  const data = g.getImageData(0, 0, w, h);
  const p = data.data;
  for (let i = 0; i < p.length; i += 4) {
    let r = p[i] * brightness, gr = p[i + 1] * brightness, b = p[i + 2] * brightness;
    r = (r - 128) * contrast + 128;
    gr = (gr - 128) * contrast + 128;
    b = (b - 128) * contrast + 128;
    const l = 0.2126 * r + 0.7152 * gr + 0.0722 * b;
    p[i] = l + (r - l) * saturate;
    p[i + 1] = l + (gr - l) * saturate;
    p[i + 2] = l + (b - l) * saturate;
  }
  g.putImageData(data, 0, 0);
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
  onFrame((m) => {
    if (m.type === 'hc:warnings' && Array.isArray(m.items)) {
      warnings = m.items.filter((w) => typeof w.src === 'string' && WARN_TEXT[w.kind]).slice(0, 50);
      warnAt = 0;
      warnBtn.hidden = !warnings.length;
      $('[data-warn-n]', warnBtn).textContent = warnings.length;
      const list = warnings.map((w) => WARN_TEXT[w.kind]()).join(tr('；', '; '));
      warnBtn.title = tr(`这个宽度下：${list}。点一下看下一处；接了对话模型时，对话框里会替你写好一句话，按发送让助手来调。`, `At this width: ${list}. Click to see the next one; with a model connected, a sentence for the assistant is written in the chat box, ready to send.`);
    } else if (m.type === 'hc:ready') {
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

// ---------- the pen: what can be added to the page, and undo/redo ----------
// The button opens what there is to add, by kind. One is chosen, the list folds away and the page is free: a
// click puts the thing there at its own size, a drag draws it at the size wanted, and what belongs to the
// page's flow (a section, columns, a divider) goes after the block pointed at. Esc lets the tool go.

const pen = $('[data-pen]');
let placing = null; // an element just added, to put where the click was once the preview reloads
let armed = null; // the tool chosen: {tool, kind, flow, file, markup}

if (pen && frame) {
  const tools = $('[data-pen-tools]', pen);
  const toggle = $('[data-pen-toggle]', pen);
  const hint = $('[data-pen-hint]', pen);
  const note = $('[data-pen-note]', pen);
  const idle = toggle.innerHTML;
  const open = (on) => {
    toggle.setAttribute('aria-expanded', String(on));
    tools.hidden = !on;
    stage.classList.toggle('pen-open', on);
    refreshUndo();
    placeBarSoon();
  };
  /** Takes up a tool (`null`: lets it go). `kind` is what the page is asked to add when it differs from the
   * tool's own name: a picture of the library is added as any picture is. */
  const arm = (tool, more = {}) => {
    const b = tool ? $(`[data-tool="${tool}"]`, pen) : null;
    armed = b ? { tool, kind: more.kind || tool, flow: b.dataset.flow || '', ...more } : null;
    for (const o of $$('[data-tool]', pen)) o.setAttribute('aria-pressed', String(o === b));
    post({ type: 'hc:tool', kind: armed?.kind || null, flow: armed?.flow || '' });
    pen.classList.toggle('armed', !!armed);
    // The button shows what is in hand; pressed again, it lets go.
    toggle.innerHTML = b ? $('svg', b).outerHTML : idle;
    toggle.setAttribute('aria-pressed', String(!!armed));
    const text = armed?.flow
      ? tr('点页面上的一块：加在它后面 · Esc 取消', 'Click a block of the page: it goes after it · Esc to cancel')
      : armed
        ? tr('点一下放下，或拖出大小 · Esc 取消', 'Click to place, or drag to size · Esc to cancel')
        : tr('选一样，再到页面上点一下，或者拖出大小', 'Choose one, then click the page or drag to size');
    hint.textContent = text;
    note.textContent = armed ? text : '';
    note.hidden = !armed;
    if (armed) open(false);
  };
  refreshUndo = () => {
    $('[data-undo]', pen).disabled = changeFrom(-1) < 0;
    $('[data-redo]', pen).disabled = changeFrom(1) < 0;
  };
  toggle.addEventListener('click', () => {
    if (armed) return arm(null);
    open(toggle.getAttribute('aria-expanded') !== 'true');
  });
  const penFile = $('[data-pen-file]', pen);
  const embed = $('[data-embed]');
  for (const b of $$('[data-tool]', pen)) {
    b.addEventListener('click', async () => {
      const tool = b.dataset.tool;
      // A picture is chosen first; the click on the page then says where.
      if (tool === 'image') return penFile.click();
      if (tool === 'library') {
        const pic = await openLibrary();
        return pic ? arm('library', { kind: 'image', file: pic }) : undefined;
      }
      if (tool === 'embed') return embed.showModal();
      arm(tool);
    });
  }
  penFile.addEventListener('change', () => {
    const file = penFile.files[0] || null;
    penFile.value = '';
    if (file) arm('image', { file });
  });
  $('[data-embed-ok]', embed).addEventListener('click', () => {
    const markup = $('[data-embed-text]', embed).value;
    if (!markup.trim()) return $('[data-embed-text]', embed).focus();
    embed.close();
    arm('embed', { markup });
  });
  $('[data-undo]', pen).addEventListener('click', () => walk(-1, true));
  $('[data-redo]', pen).addEventListener('click', () => walk(1, true));
  onFrame((m) => {
    // Only the tool chosen here adds anything: a page script cannot add elements on its own.
    if (m.type === 'hc:add' && m.refused === 'drawn' && armed) {
      arm(null);
      toast(tr('这里加不进去', 'Nothing can be added here'), tr('这一块是页面的脚本画出来的，它重画时不会留下加进去的东西：请在对话里说要加什么。', 'The page’s script draws this part, and draws it again without what was added: say in the chat what to add.'), true);
    } else if (m.type === 'hc:add' && typeof m.src === 'string' && armed && m.kind === armed.kind) {
      const tool = armed;
      arm(null);
      // On a record's own page the preview names that record's rich text: what is added goes into it. On a page of
      // many, the field of the record clicked (`near`): its rich text takes it, else the page's template does.
      const field = typeof m.field === 'string' ? m.field : '';
      const near = typeof m.near === 'string' ? m.near.slice(0, 200) : '';
      const after = m.place === 'after';
      const adding =
        tool.kind === 'image'
          ? canvasImage(m.src, 'add', tool.file, '', field, near)
          : canvasSave('/admin/canvas/add', { src: m.src, kind: tool.kind, field, near, place: after ? 'after' : '', markup: tool.markup || '' });
      adding
        .then((out) => {
          noteLanded(out, field);
          // What joined the page's flow stays where the page puts it; the rest goes where the click was, except what
          // was put after a list: it stays where it shows, once.
          const free = !after && m.x != null && out.landed !== 'list';
          placing = { src: out.src, x: free ? m.x : null, y: m.y, sx: m.sx, sy: m.sy, w: free ? m.w : null, h: free ? m.h : null };
          reloadFrames();
        })
        .catch((err) => toast(tr('没加上', 'Not added'), err.message, true));
    } else if (m.type === 'hc:drop' && m.file instanceof Blob && typeof m.src === 'string') {
      // A picture dragged or pasted into the page: uploaded, then put where it landed (or in place of the
      // picture it was dropped on), selected for its handles.
      const field = typeof m.field === 'string' ? m.field : '';
      const near = typeof m.near === 'string' && !m.replace ? m.near.slice(0, 200) : '';
      canvasImage(m.src, m.replace ? 'replace' : 'add', m.file, typeof m.tag === 'string' ? m.tag : '', m.replace ? '' : field, near)
        .then((out) => {
          noteLanded(out, field);
          placing = { src: out.src, x: m.replace || out.landed === 'list' ? null : m.x ?? null, y: m.y ?? null, sx: m.sx, sy: m.sy };
          reloadFrames();
        })
        .catch((err) => toast(tr('图片没放上', 'Picture not placed'), err.message, true));
    } else if (m.type === 'hc:drop' && m.refused === 'drawn') {
      toast(tr('这里放不了图片', 'No picture here'), tr('这一块是页面的脚本画出来的，它重画时不会留下放进去的图片：请在对话里说。', 'The page’s script draws this part, and draws it again without the picture: say in the chat.'), true);
    } else if (m.type === 'hc:drop' && m.refused) {
      toast(tr('只能放图片', 'Pictures only'), tr('拖进来的不是图片：JPG、PNG、WebP、GIF 都可以。', 'What was dropped is not a picture: JPG, PNG, WebP or GIF.'), true);
    } else if (m.type === 'hc:ready' && placing) {
      post(Object.assign({ type: 'hc:place' }, placing));
      placing = null;
    } else if (m.type === 'hc:ready' && armed) {
      // The page loaded again with a tool in hand: it is told once more.
      post({ type: 'hc:tool', kind: armed.kind, flow: armed.flow });
    } else if (m.type === 'hc:key' && m.key === 'escape' && armed) {
      arm(null);
    }
    // A record's own page: what is added there goes into the record's text, which takes words, pictures and
    // simple shapes. What it cannot take is not offered there.
    if (m.type === 'hc:ready') pen.classList.toggle('in-text', !!m.rich);
  });
  document.addEventListener('keydown', (e) => {
    const typing = e.target.closest?.('input, textarea, select, [contenteditable]');
    if (e.key === 'Escape' && armed) return arm(null);
    if (e.key === 'Escape' && toggle.getAttribute('aria-expanded') === 'true' && !typing) return open(false);
    // With the list open, a letter takes up the tool that carries it.
    if (typing || e.metaKey || e.ctrlKey || e.altKey || toggle.getAttribute('aria-expanded') !== 'true') return;
    const b = $(`[data-tool][aria-keyshortcuts="${e.key.toUpperCase()}"]`, pen);
    if (b) {
      e.preventDefault();
      b.click();
    }
  });
  // A press outside the list folds it away.
  document.addEventListener('pointerdown', (e) => {
    if (toggle.getAttribute('aria-expanded') === 'true' && !pen.contains(e.target) && !e.target.closest('dialog')) open(false);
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

// ---------- sliders: the line is filled as far as the knob ----------

/** Says where a slider's knob is, as a part of its line (`--p`), so the stylesheet can fill the line up to it. */
function paintRange(el) {
  const min = Number(el.min) || 0, max = Number(el.max) || 100;
  el.style.setProperty('--p', `${max > min ? ((Number(el.value) - min) / (max - min)) * 100 : 0}%`);
}
function paintRanges(root = document) {
  for (const el of $$('input[type=range]', root)) paintRange(el);
}
document.addEventListener('input', (e) => { if (e.target instanceof HTMLInputElement && e.target.type === 'range') paintRange(e.target); });
paintRanges();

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
  // A row's form tells the server which fields the person changed, and only those are written: what a browser
  // sends back for one left alone is not always what was shown (a select with no such option, a line break in a
  // one-line input, a time's seconds). The fields a refused save had changed come back named and stay changed.
  const told = $('input[data-changed]', f);
  if (told) {
    for (const name of told.value ? JSON.parse(told.value) : []) start.set(name, '\u0001');
    f.addEventListener('formdata', (e) => e.formData.set('changed', JSON.stringify([...snapshot(f)].filter(([k, v]) => start.get(k) !== v).map(([k]) => k))));
  }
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

// ---------- a project's zip in parts ----------
// The zip goes to the server in pieces (`/admin/env/uploads`, 16 MB each), each one sent again when it fails, so
// a large one passes a proxy's limit on one request and a dropped connection costs one piece. After a reload the
// same file goes on from where the server's bytes end (its upload is kept under its name, size and date). Then
// the form is sent as it always was, naming the upload in place of the file. Without this script the form sends
// the file itself, up to 64 MB.
{
  const up = $('form[data-parts]');
  const input = up && $('input[type=file]', up);
  const said = up && $('[data-parts-progress]', up);
  const mb = (n) => (n / 1048576).toFixed(0);
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const json = async (r) => { try { return await r.json(); } catch (e) { return {}; } };
  const failed = (j, r) => new Error(j.error || tr(`出错了（${r.status}）`, `Something went wrong (${r.status})`));
  const keyOf = (file) => `hc-upload:${SYSTEM}:${file.name}:${file.size}:${file.lastModified}`;
  const send = async (file) => {
    const key = keyOf(file);
    let id = localStorage.getItem(key);
    let at = 0;
    let part = 16 << 20;
    if (id) {
      const r = await fetch(withSystem(`/admin/env/uploads/${id}`), { credentials: 'same-origin' }).catch(() => null);
      if (r && r.ok) at = (await json(r)).length || 0;
      else id = null;
    }
    if (!id) {
      const r = await fetch('/admin/env/uploads', { method: 'POST', body: form({ size: file.size, name: file.name }), credentials: 'same-origin' });
      const j = await json(r);
      if (!r.ok) throw failed(j, r);
      ({ id, part } = j);
      localStorage.setItem(key, id);
    }
    for (let tries = 0; at < file.size;) {
      said.textContent = tr(`正在上传：${mb(at)} / ${mb(file.size)} MB`, `Uploading: ${mb(at)} of ${mb(file.size)} MB`);
      const r = await fetch(`/admin/env/uploads/${id}?at=${at}`, { method: 'PUT', body: file.slice(at, at + part), headers: { 'x-csrf-token': csrf }, credentials: 'same-origin' }).catch(() => null);
      if (r && (r.ok || r.status === 409)) {
        at = (await json(r)).length ?? at;
        tries = 0;
        continue;
      }
      if (r && r.status < 500) throw failed(await json(r), r);
      // The connection, or the server for a moment: again in a while, from wherever its bytes end by then.
      if (++tries > 8) throw new Error(tr('连不上服务器，上传停在这里了：再点一次接着传。', 'The server cannot be reached; the upload stopped here. Press again to go on.'));
      said.textContent = tr(`连接断了，${2 ** tries} 秒后接着传……`, `Connection lost; going on in ${2 ** tries} s…`);
      await wait(1000 * 2 ** tries);
      const again = await fetch(withSystem(`/admin/env/uploads/${id}`), { credentials: 'same-origin' }).catch(() => null);
      if (again && again.ok) at = (await json(again)).length ?? at;
    }
    return id;
  };
  if (up && input) {
    up.addEventListener('submit', async (e) => {
      const file = input.files && input.files[0];
      if (up.dataset.sent || !file) return;
      e.preventDefault();
      const button = $('button[type=submit]', up);
      button.disabled = true;
      said.hidden = false;
      try {
        const id = await send(file);
        // The form takes the upload: its id is of no use to a later visit.
        localStorage.removeItem(keyOf(file));
        said.textContent = tr('传完了，正在包进来……', 'Uploaded; bringing it in…');
        const named = Object.assign(document.createElement('input'), { type: 'hidden', name: 'upload', value: id });
        up.append(named);
        // The file is on the server: the form goes without it.
        input.disabled = true;
        up.dataset.sent = '1';
        up.requestSubmit();
      } catch (err) {
        said.textContent = err.message;
        button.disabled = false;
      }
    });
  }
}
