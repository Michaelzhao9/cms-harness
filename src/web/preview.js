// cms-harness preview: draws change markers over the page and talks to the admin that frames it.
//
// The page is served under the admin's preview entry, /_hc/preview/<token>/… on the admin's own address, in a
// sandbox without allow-same-origin, so its own origin is opaque ("null"). It never reaches the admin's DOM. The
// page's own scripts share its window, so nothing goes through it: this script, the first in the page, makes a
// MessageChannel and sends one port up to the admin's origin with the value the server wrote into its tag for this
// one load ({type:"hc:hello", once}), taken out of the tag before any page script runs. The admin asks the server
// about the value, which is good once, and only then listens on that port, answering {type:"hc:welcome"} on it; until
// then the hello is offered again on a new channel (the admin's script may start after this one). Every message below
// goes through the channel answered.
// The server keeps the page's own absolute paths under the preview (attributes, CSS, the import map); this script
// does the same for fetch() and XMLHttpRequest, and reports paths without the prefix.
//
// admin -> preview: {type:"hc:activate", n} {type:"hc:pick", on} {type:"hc:back"} {type:"hc:forward"} {type:"hc:mark-color", color}
//                   {type:"hc:style", src, prop, value} {type:"hc:deselect"} {type:"hc:edit", src} {type:"hc:scroll-back"}
// preview -> admin: {type:"hc:ready", path, changes, canBack, canForward} {type:"hc:picked", items:[{path, selector, text, change}]}
//                   {type:"hc:navigated", path, canBack, canForward}
//                   {type:"hc:select", src, tag, text, rect, style, menu, own} {type:"hc:rect", rect} {type:"hc:deselect"} {type:"hc:text", src, text, was, field, next, page, el}
//                   {type:"hc:drop", file, src, tag, replace, field, x, y, sx, sy} (a picture dropped or pasted in)
//                   {type:"hc:add", kind, src, place, near, x, y, w, h, sx, sy} (the pen: a click, or a box drawn to size;
//                   `near`: the field of one record the element clicked shows)
//                   {type:"hc:open", what:"image", src} (a picture was double-clicked)
// preview -> admin: {type:"hc:dup", src, tag, x, y, sx, sy} (an Alt-drag let go: a copy goes to x, y)
// admin -> preview: {type:"hc:tool", kind, flow} {type:"hc:choose", src} {type:"hc:place", src, x, y, w, h, sx, sy}
//                   {type:"hc:scope", one} (a drawn element: every one of its kind, or this one alone)
//                   {type:"hc:keydown", key, shift, alt, meta, ctrl} (a key pressed in the admin that no field there took)
//                   {type:"hc:align", how} (several selected: lined up by their left, center, right, top, middle or bottom)
// Several selected: hc:select names the others (`group`: {src, tag, text}), and a move of them all is one hc:move
// with the others' places in `also` ({src, tag, x, y, from}).
//                   {type:"hc:check", el, was, text} -> {type:"hc:checked", el, shows} (does a drawn element show its new words?)
//                   {type:"hc:end"} (the person pressed in the admin: an edit in progress ends)
// preview -> admin: {type:"hc:bye"} (the page is left)
// The canvas (selecting, editing text) only reports: the admin page checks and saves every edit. An element is
// named by its key: `<file>#<n>` for one a template writes, `<file>#<n> <selector>` for one the page's script draws.

// In the sandbox (no allow-same-origin) reading localStorage, sessionStorage or document.cookie throws, and a page
// that touches them at start stops dead: a blank preview. The page gets in-memory ones instead, so it runs as it
// would for a visitor; nothing is kept after the page is left. Runs before the page's own scripts.
(() => {
  // Kept in objects without a prototype, read with `in` and `for…in`: a page script that replaces Map's or Array's
  // functions is handed nothing of them.
  const memory = () => {
    const m = Object.create(null);
    let count = 0;
    return {
      getItem: (k) => (String(k) in m ? m[String(k)] : null),
      setItem: (k, v) => { const key = String(k); if (!(key in m)) count++; m[key] = String(v); },
      removeItem: (k) => { const key = String(k); if (key in m) { count--; delete m[key]; } },
      clear: () => { for (const k in m) delete m[k]; count = 0; },
      key: (i) => { let n = 0; for (const k in m) if (n++ === Number(i)) return k; return null; },
      get length() { return count; },
    };
  };
  for (const name of ["localStorage", "sessionStorage"]) {
    try { window[name].getItem("hc"); } catch (e) {
      try { Object.defineProperty(window, name, { value: memory(), configurable: true }); } catch (_) { /* left as it is */ }
    }
  }
  try { void document.cookie; } catch (e) {
    const jar = Object.create(null);
    try {
      Object.defineProperty(document, "cookie", {
        configurable: true,
        get: () => { let all = ""; for (const k in jar) all += (all ? "; " : "") + k + "=" + jar[k]; return all; },
        set: (text) => {
          const pair = String(text).split(";")[0], at = pair.indexOf("=");
          const k = (at < 0 ? pair : pair.slice(0, at)).trim(), v = at < 0 ? "" : pair.slice(at + 1).trim();
          if (/max-age=0|expires=thu, 01 jan 1970/i.test(text)) delete jar[k]; else if (k) jar[k] = v;
        },
      });
    } catch (_) { /* left as it is */ }
  }
})();

(() => {
  "use strict";
  // ---- what a page script cannot change: taken now, before any script of the page runs ----
  // The page shares this window: every built-in function, every prototype and every global it can replace or wrap
  // once its own scripts run, and a function of this script handed to one it replaced is the page's to call. From
  // here to its end this script keeps to three rules (tests/preview_hostile.rs reads it for the shapes that break them):
  // - it gives none of its functions to anything a page can replace: no list function of Array.prototype, no
  //   iterator (for…of, spread, a list taken apart into names, Array.from), no `then`, no call, apply or bind looked
  //   up on a function, no Map or Set function looked up on the map; lists go through `each`, `map` and the others
  //   below, which read them by index, and what the browser reads as a list is given an iterator of its own (`seq`);
  // - its state is in closures, in lists written with defineProperty (a write past a list's end, and a read of an
  //   index it does not have, go to Array.prototype, where a page can put a setter or a getter), and in objects
  //   without a prototype or with every field written in their literal (a field an object lacks is looked for on
  //   Object.prototype, and written there when a page put a setter on it);
  // - the port, the messages waiting for it and the grant (`inside`, below) pass through nothing a page can replace.
  // What it still asks the page's own world (the DOM, CSS, strings, Math) a page that replaced it can answer wrong:
  // what the person's own gesture is about may then be bent, as such a page could bend it by drawing itself
  // otherwise. It never makes the preview say the person did what they did not, nor hands the page the channel.
  const apply = Reflect.apply, construct = Reflect.construct;
  const { create, assign, defineProperty, getOwnPropertyDescriptor } = Object;
  const { stringify, parse } = JSON;
  const getter = (proto, name) => { const d = proto && getOwnPropertyDescriptor(proto, name); return d && d.get; };
  // What a gesture began is often finished later (a timer, the next frame): a page script that replaces these
  // later cannot take that up.
  const { setTimeout, clearTimeout, requestAnimationFrame } = window;
  const promiseThen = Promise.prototype.then;
  const mapGet = Map.prototype.get, mapSet = Map.prototype.set, mapDelete = Map.prototype.delete, mapEach = Map.prototype.forEach;
  const ITER = Symbol.iterator;

  // Lists, by index. `own` writes a field of this script's own, never through a setter a page put on a prototype.
  const own = (o, k, v) => { defineProperty(o, k, { __proto__: null, value: v, writable: true, enumerable: true, configurable: true }); return v; };
  const add = (list, v) => own(list, list.length, v);
  const copy = (like) => { const out = []; for (let i = 0, n = like ? like.length : 0; i < n; i++) own(out, i, like[i]); return out; };
  const plus = (list, v) => { const out = copy(list); add(out, v); return out; };
  // An index the list may not have is not looked up.
  const nth = (list, i) => (i >= 0 && i < list.length ? list[i] : undefined);
  const each = (list, fn) => { for (let i = 0, n = list.length; i < n; i++) fn(list[i], i); };
  const map = (list, fn) => { const out = []; for (let i = 0, n = list.length; i < n; i++) own(out, i, fn(list[i], i)); return out; };
  // `most`: no more than that many.
  const filter = (list, fn, most) => { const out = []; for (let i = 0, n = list.length; i < n && !(out.length >= most); i++) if (fn(list[i], i)) add(out, list[i]); return out; };
  const findIndex = (list, fn) => { for (let i = 0, n = list.length; i < n; i++) if (fn(list[i], i)) return i; return -1; };
  const find = (list, fn) => nth(list, findIndex(list, fn));
  const some = (list, fn) => findIndex(list, fn) >= 0;
  const every = (list, fn) => findIndex(list, (v, i) => !fn(v, i)) < 0;
  const indexOf = (list, v) => findIndex(list, (x) => x === v || (x !== x && v !== v));
  const includes = (list, v) => indexOf(list, v) >= 0;
  const join = (list, sep) => { let all = ""; for (let i = 0, n = list.length; i < n; i++) all += (i ? sep : "") + list[i]; return all; };
  // ponytail: insertion sort, for the few change numbers a page carries.
  const sorted = (list) => {
    const out = copy(list);
    for (let i = 1; i < out.length; i++) for (let k = i; k > 0 && out[k - 1] > out[k]; k--) { const t = out[k]; out[k] = out[k - 1]; out[k - 1] = t; }
    return out;
  };
  // Words to look up: an object without a prototype, so a page cannot add to them.
  const words = (text) => { const set = create(null); each(text.split(" "), (w) => { set[w] = true; }); return set; };
  // An object of this script's own whose fields are written later: none is looked for on Object.prototype.
  const rec = (o) => assign(create(null), o);
  // A list the browser reads as a sequence (a port to send, an observer's filter): it would look for the list's
  // iterator on Array.prototype, where a page can put one that sees or changes the list. This one is the list's own.
  const seq = (list) => {
    let i = 0;
    const it = { __proto__: null, next: () => (i < list.length ? { __proto__: null, done: false, value: list[i++] } : { __proto__: null, done: true, value: undefined }) };
    return { __proto__: null, [ITER]: () => it };
  };

  const dataOf = getter(MessageEvent.prototype, "data");
  const portPost = MessagePort.prototype.postMessage;
  const portClose = MessagePort.prototype.close;
  const onMessage = getOwnPropertyDescriptor(MessagePort.prototype, "onmessage").set;
  const port1 = getter(MessageChannel.prototype, "port1"), port2 = getter(MessageChannel.prototype, "port2");
  const Channel = MessageChannel;
  const listen = EventTarget.prototype.addEventListener;
  const Observer = window.MutationObserver, observe = Observer && Observer.prototype.observe;
  const Sizer = window.ResizeObserver, sizeObserve = Sizer && Sizer.prototype.observe;
  // A listener, added with the browser's own function: a page that replaced addEventListener never sees it. Its
  // options are read without Object.prototype, where a page could put a `signal` that takes it off again.
  const on = (target, type, fn, opts) => apply(listen, target, [type, fn, opts && typeof opts === "object" ? rec(opts) : opts]);
  // Made by the browser for the person's own input, not by a script (dispatchEvent) or a call of a page script's
  // own with an object of its own: the browser's own getter answers only for a real event. isTrusted is the event's
  // own property in both engines; the prototype's is taken where an engine has it there.
  const trustedOf = getter(new Event("hc"), "isTrusted") || getter(Event.prototype, "isTrusted");
  const trusted = (e) => { try { return apply(trustedOf, e, []) === true; } catch (_) { return false; } };
  // What a handler of the person's input reads of the event, through the browser's own getters, so a page that
  // redefines them (a `key` that always says Delete) does not choose what a key or a press does.
  const READS = map([
    [Event.prototype, ["target", "type"]],
    [window.MouseEvent && MouseEvent.prototype, ["button", "clientX", "clientY", "shiftKey", "altKey", "metaKey", "ctrlKey", "relatedTarget"]],
    [window.KeyboardEvent && KeyboardEvent.prototype, ["key", "shiftKey", "altKey", "metaKey", "ctrlKey", "isComposing", "keyCode"]],
    [window.DragEvent && DragEvent.prototype, ["dataTransfer"]],
    [window.ClipboardEvent && ClipboardEvent.prototype, ["clipboardData"]],
    [window.InputEvent && InputEvent.prototype, ["inputType"]],
  ], (group) => filter(map(group[1], (name) => [name, getter(group[0], name)]), (read) => read[1]));
  const prevent = Event.prototype.preventDefault, stop = Event.prototype.stopPropagation;
  const read = (e) => {
    const v = create(null);
    for (let i = 0; i < READS.length; i++) {
      const group = READS[i];
      // A group the event's kind does not have throws at its first getter: none of it is read.
      try { for (let k = 0; k < group.length; k++) v[group[k][0]] = apply(group[k][1], e, []); } catch (_) { /* not this kind */ }
    }
    v.isTrusted = true;
    v.preventDefault = () => apply(prevent, e, []);
    v.stopPropagation = () => apply(stop, e, []);
    return v;
  };
  // While this script handles the person's own event, or a message from the admin, `inside` is more than 0. Only then
  // can it say the person did something (select, write, move, size, add, drop, a key): a function of this script that
  // a page script got hold of and calls on its own is told nothing goes out.
  let inside = 0;
  const ACTIONS = words("hc:select hc:text hc:move hc:dup hc:resize hc:key hc:drop hc:add hc:open hc:picked hc:hidden");
  const person = (fn) => (e) => {
    if (!trusted(e)) return;
    inside++;
    try { fn(read(e)); } finally { inside--; }
  };
  const onPerson = (target, type, fn, opts) => on(target, type, person(fn), opts);
  // What the person's event began and a timer of this script finishes is still the person's.
  const later = (fn, ms) => {
    const mine = inside > 0;
    return setTimeout(() => {
      if (mine) inside++;
      try { fn(); } finally { if (mine) inside--; }
    }, ms);
  };

  const ORIGIN = new URL(location.href).origin;
  const framed = window.parent !== window;
  const script = document.currentScript;
  const pageChanges = map(filter(((script && script.dataset.hcPage) || "").split(","), (n) => n !== ""), Number);
  const BASE = (script && script.dataset.hcBase) || "";
  // The template the page was drawn from (the server says so): the files its words are looked for in.
  const FILE = (script && script.dataset.hcFile) || "";
  // The admin's channel is made below, before any script of the page runs. The value of this load is taken out of the
  // tag first.
  const ONCE = (script && script.getAttribute("data-hc-once")) || "";
  if (script) script.removeAttribute("data-hc-once");
  const up = framed ? window.parent : null;
  const upPost = up && up.postMessage;
  let fromAdmin = () => {};
  // The admin's script may not be listening yet when this runs (it loads after the frame starts): the hello is
  // offered again, each time on a channel of its own, until the admin answers on one (`hc:welcome`). That one is the
  // channel; what was sent before it goes out on it then. Both lists are objects without a prototype, counted by `n`.
  let port = null;
  const offered = create(null);
  offered.n = 0;
  let waiting = create(null);
  waiting.n = 0;
  // Every message is an object literal written here, its type last: no function a page script can replace builds it.
  const send = (msg) => {
    if (!inside && ACTIONS[msg.type] === true) return;
    if (port) apply(portPost, port, [msg]);
    else if (offered.n) waiting[waiting.n++] = msg;
  };
  const offer = () => {
    if (port || offered.n >= 40) return;
    const ch = new Channel();
    const mine = apply(port1, ch, []);
    apply(onMessage, mine, [(ev) => {
      const d = apply(dataOf, ev, []);
      if (!d || typeof d !== "object") return;
      if (!port) {
        port = mine;
        for (let i = 0; i < offered.n; i++) if (offered[i] !== mine) apply(portClose, offered[i], []);
        const sent = waiting;
        waiting = create(null);
        waiting.n = 0;
        for (let i = 0; i < sent.n; i++) apply(portPost, port, [sent[i]]);
      }
      // Its own fields only: one it left out is not looked for on Object.prototype, where a page could put it.
      const m = assign(create(null), d);
      if (mine !== port || m.type === "hc:welcome") return;
      inside++;
      try { fromAdmin(m); } finally { inside--; }
    }]);
    offered[offered.n++] = mine;
    apply(upPost, up, [{ once: ONCE, type: "hc:hello" }, ORIGIN, seq([apply(port2, ch, [])])]);
    setTimeout(offer, offered.n < 20 ? 150 : 1000);
  };
  if (up && ONCE) offer();
  // Leaving the page: the admin lets go of this port.
  on(window, "pagehide", (e) => { if (trusted(e)) { flushNudge(); send({ type: "hc:bye" }); } });

  // A project that routes itself reads its own address: it must see the one it will have when live, not the
  // preview's. The server made the page's relative addresses absolute, and requests are kept in the preview below.
  const LIVE = !!(script && script.dataset.hcLive != null && BASE && location.pathname.startsWith(BASE));
  if (LIVE) {
    try { history.replaceState(history.state, "", (location.pathname.slice(BASE.length) || "/") + location.search + location.hash); } catch (e) { /* it stays under the preview */ }
  }

  // An absolute site path, moved under the preview; server routes and other hosts stay.
  // The page's own sign-in (/api/v1/members/…) goes to the preview too, which lets the admin in as a stand-in; so
  // does what a page asks the site's own API (its content, its search, its assistant), answered there as the
  // site would answer whom the preview is seen as, and what it asks under /api/v1/ of its own back end
  // (`/api/v1/rooms`, a project wrapped as it came), answered by the drafted routes. The rest of the environment's
  // API takes a key, which no page holds.
  const SITE_PATH = /^\/(?![\/\\]|(?:admin|api\/v1\/(?:tools|uploads|ends|site|media)|uploads|_hc|mcp)(?:[\/?#]|$))/;
  // Once the frame's address is the live one, a request written relative to the page would leave the preview.
  const fromPage = (u) => {
    if (!LIVE || typeof u !== "string" || /^([a-z][a-z0-9+.-]*:|[\/#?])/i.test(u) || !u) return u;
    try { const abs = new URL(u, location.href); return abs.pathname + abs.search; } catch (e) { return u; }
  };
  // An address written whole on the page's own host is the site too: a Socket.IO client polls at one
  // (`http://<host>/socket.io/?EIO=4…`).
  const inPreview = (v) => {
    const u = fromPage(v);
    if (typeof u === "string" && /^https?:\/\//i.test(u)) return liveInPreview(u);
    return typeof u === "string" && BASE && SITE_PATH.test(u) ? BASE + u : u;
  };
  const realFetch = window.fetch;

  // What the page asks of a back end as it runs is told to the environment, which keeps it for the system's checks:
  // a back end grown for this front end is then held against what the front end really asks, not only against
  // what its code reads like. Told in small batches, to the preview's own address; never read back here.
  let asked = [];
  let telling = 0;
  const tell = (by, method, url) => {
    try {
      const abs = new URL(String(url), location.href);
      // The page's own host (the preview's, or the live one a socket is opened on) is the site: only the path counts.
      const here = abs.host === location.host;
      let at = here ? abs.pathname + abs.search : abs.protocol.replace(/^ws/, "http") + "//" + abs.host + abs.pathname + abs.search;
      if (here && BASE && at.startsWith(BASE)) at = at.slice(BASE.length) || "/";
      if (here && at.startsWith("/_hc/")) return;
      add(asked, { by, method: String(method || "GET").toUpperCase(), url: at, page: path().split(/[?#]/)[0] });
      if (!telling) telling = setTimeout(flush, 250);
    } catch (e) { /* an address that cannot be read is not told */ }
  };
  const flush = () => {
    telling = 0;
    const batch = filter(asked, (_, k) => k < 50);
    asked = filter(asked, (_, k) => k >= 50);
    if (!batch.length || !BASE || !realFetch) return;
    apply(promiseThen, apply(realFetch, window, [BASE + "/_hc/asked", { method: "POST", headers: { "Content-Type": "text/plain" }, body: stringify(batch), keepalive: true }]), [undefined, () => {}]);
    if (asked.length) telling = setTimeout(flush, 250);
  };
  on(window, "pagehide", flush);

  if (realFetch) window.fetch = function (input, init) {
    const url = input && typeof input === "object" && "url" in input ? input.url : input;
    tell("fetch", (init && init.method) || (input && input.method), fromPage(url));
    return apply(realFetch, window, [inPreview(input), init]);
  };
  const realOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (method, url) {
    tell("client", method, fromPage(url));
    const args = copy(arguments);
    own(args, 1, inPreview(url));
    return apply(realOpen, this, args);
  };
  // A socket and a stream the page opens at the site go to the preview too, where the drafted routes answer:
  // what the preview's own requests signal comes back on them, so live updates are tried with the rest. A page
  // writes a socket's address whole (`ws://` + location.host + "/ws"): the site's own host is the site.
  const liveInPreview = (v) => {
    try {
      const abs = new URL(String(v), location.href);
      if (!BASE || abs.host !== location.host || !SITE_PATH.test(abs.pathname)) return v;
      abs.pathname = BASE + abs.pathname;
      return abs.href;
    } catch (e) { return v; }
  };
  each([["WebSocket", "socket"], ["EventSource", "stream"]], (kind) => {
    const name = kind[0], by = kind[1], Real = window[name];
    if (!Real) return;
    const Told = function (url) {
      tell(by, "GET", url);
      const args = copy(arguments);
      own(args, 0, liveInPreview(url));
      return construct(Real, args);
    };
    Told.prototype = Real.prototype;
    each(["CONNECTING", "OPEN", "CLOSING", "CLOSED"], (k) => { if (k in Real) Told[k] = Real[k]; });
    try { window[name] = Told; } catch (e) { /* left as it is */ }
  });
  const realBeacon = navigator.sendBeacon;
  if (realBeacon) {
    // A beacon to the site goes to the preview's site, as a fetch does: sent as written it would land on the admin's own address.
    try { navigator.sendBeacon = (url, data) => { tell("client", "POST", fromPage(url)); return apply(realBeacon, navigator, [inPreview(typeof url === "string" ? url : String(url)), data]); }; } catch (e) { /* left as it is */ }
  }
  on(document, "submit", (e) => {
    const f = e.target;
    if (f && f.getAttribute && f.getAttribute("action")) tell("form", f.getAttribute("method") || "GET", f.getAttribute("action"));
  }, true);

  // The page's path as a visitor sees it: without the preview's prefix.
  const path = () => {
    const u = new URL(location.href);
    const p = BASE && u.pathname.startsWith(BASE) ? u.pathname.slice(BASE.length) || "/" : u.pathname;
    return p + u.search + u.hash;
  };

  // ---- history: the frame's own stack, kept in window.name (it survives navigations; storage does not exist here) ----
  const KEY = "hc-preview:";
  let hist = rec({ stack: [], i: -1 });
  try { if (window.name.startsWith(KEY)) hist = rec(parse(window.name.slice(KEY.length))); } catch (e) { /* start over */ }
  // The page can write window.name too: what is not a stack starts over.
  if (!Array.isArray(hist.stack) || typeof hist.i !== "number") hist = rec({ stack: [], i: -1 });
  const navType = (performance.getEntriesByType("navigation")[0] || {}).type;
  const here = path();
  const firstLoad = hist.i < 0;
  if (navType === "back_forward" && hist.stack[hist.i - 1] === here) hist.i -= 1;
  else if (navType === "back_forward" && hist.stack[hist.i + 1] === here) hist.i += 1;
  else if (navType === "reload" && hist.stack[hist.i] === here) { /* same entry */ }
  else { hist.stack = filter(hist.stack, (_, k) => k <= hist.i); add(hist.stack, here); hist.i = hist.stack.length - 1; }
  // Where the page shown before this one was scrolled to (noted below, a moment after each scroll). The note is
  // taken out of what is kept: a page that is never scrolled is at its top.
  const leftAt = hist.at;
  delete hist.at;
  const save = () => { try { window.name = KEY + stringify(hist); } catch (e) { /* ignore */ } };
  save();
  // A message that says where the page is, its type last.
  const where = (type, more) => assign(create(null), { path: path(), canBack: hist.i > 0, canForward: hist.i < hist.stack.length - 1 }, more, { type });
  let scrollNoted = 0;
  const noteScroll = () => {
    clearTimeout(scrollNoted);
    scrollNoted = setTimeout(() => { hist.at = { path: path(), x: scrollX, y: scrollY }; save(); }, 150);
  };
  // The admin loaded this same page again itself, after a change (hc:scroll-back): back to where it was scrolled
  // to, at once, so the page looks as if it had never left. A page still loading its pictures may not be that
  // long yet: once more when it is, unless the person has scrolled since.
  const scrollBack = () => {
    if (!leftAt || typeof leftAt.path !== "string" || leftAt.path.split("#")[0] !== path().split("#")[0]) return;
    const go = () => scrollTo({ left: Number(leftAt.x) || 0, top: Number(leftAt.y) || 0, behavior: "instant" });
    go();
    hist.at = leftAt;
    save();
    const got = scrollY;
    if (Math.abs(got - (Number(leftAt.y) || 0)) > 1 && document.readyState !== "complete") {
      on(window, "load", () => { if (Math.abs(scrollY - got) <= 1) go(); }, { once: true });
    }
  };

  // ---- markers ----
  const overlay = document.createElement("div");
  overlay.id = "hc-overlay";
  let selected = null; // chosen by the admin (hc:activate)
  let pointed = null; // under the pointer
  let picking = false;
  let hovered = null;
  let picked = [];
  let dropOver = null; // the element a picture being dragged in would land in

  const marks = () => copy(document.querySelectorAll("[data-hc-change]"));
  // Spans may break across lines and regions have no box of their own (display:contents): measure the contents.
  const rectOf = (el) => {
    const r = document.createRange();
    r.selectNodeContents(el);
    const box = r.getBoundingClientRect();
    return box.width || box.height ? box : el.getBoundingClientRect();
  };
  // The overlay's boxes are made once and kept: a draw moves them, and makes or takes away only what came or
  // went. A box is moved by transform, which costs the page no layout, and its size is written only when it
  // changed. So a drag or a scroll with something selected rebuilds nothing, and a ring can fade to its active look.
  const make = (cls) => {
    const node = document.createElement("div");
    node.className = cls;
    node.hidden = true;
    return overlay.appendChild(node);
  };
  const put = (node, x, y, w, h) => {
    const at = `translate3d(${x}px, ${y}px, 0)`;
    if (node.hcAt !== at) { node.hcAt = at; node.style.transform = at; }
    const size = w == null ? "" : w + " " + h;
    if (size && node.hcSize !== size) { node.hcSize = size; node.style.width = w + "px"; node.style.height = h + "px"; }
    node.hidden = false;
  };
  // As many boxes of one kind as there are things to outline.
  const fit = (pool, n, cls) => {
    while (pool.length < n) add(pool, make(cls));
    while (pool.length > n) { pool[pool.length - 1].remove(); pool.length -= 1; }
  };
  const rings = new Map(); // a marked element -> its ring and its dot (two elements can carry one change number)
  let frame = 0; // counts draws: a ring not drawn in this one goes
  const hoverBox = make("hc-hover");
  const overBox = make("hc-over"); // what a click would select: the element under the pointer
  const drawBox = make("hc-draw"); // the box being drawn with a tool
  const insertLine = make("hc-insert"); // where a block added to the flow of the page would go
  const sames = []; // boxes for the other elements from the selected one's template line
  const groupBoxes = []; // boxes for the others selected with it
  const frameBox = make("hc-draw"); // the frame dragged out to select what is inside it
  const selBox = make("hc-sel");
  const SPOTS = [[0, 0], [.5, 0], [1, 0], [0, .5], [1, .5], [0, 1], [.5, 1], [1, 1]];
  const handles = map(SPOTS, (spot) => {
    const x = spot[0], y = spot[1];
    const h = make("hc-handle");
    h.dataset.dir = (y === 0 ? "n" : y === 1 ? "s" : "") + (x === 0 ? "w" : x === 1 ? "e" : "");
    return h;
  });
  const sizeTag = make("hc-size");
  const guideX = make("hc-guide v"), guideY = make("hc-guide h");
  const gapMarks = []; // the gaps of even spacing, each with its width
  const pickedBoxes = [];
  let drawn = false; // something is outlined now

  const draw = () => {
    const list = marks();
    const hov = picking && hovered ? hovered : dropOver;
    if (sel && !sel.isConnected) refind();
    const on = sel && sel.isConnected ? sel : null;
    // A page that moves by itself (an animation, a ticker) brings us here every frame: with nothing to outline
    // and nothing outlined, that is all that happens.
    const over = !picking && !tool && !drag && !editing && under && under.isConnected && under !== on ? under : null;
    const into = tool && toolFlow && flowAt && flowAt.isConnected ? flowAt : null;
    if (!list.length && !drawn && !hov && !on && !guide && !picked.length && !over && !into && !drawing && !framing) return;

    // Everything is measured first and written after: a write between two measurements makes the browser lay
    // the page out again for the second.
    const markRects = map(list, rectOf);
    const hovRect = hov && hov.getBoundingClientRect();
    const overRect = over && over.getBoundingClientRect();
    const intoRect = into && into.getBoundingClientRect();
    // While it is dragged, the selected element's template line is the list found when the drag began.
    const others = on ? filter(drag && drag.el === on ? drag.same : matches(selKey), (el) => el !== on) : [];
    const otherRects = map(others, (el) => el.getBoundingClientRect());
    const b = on && on.getBoundingClientRect();
    const pickedRects = map(picked, (el) => el.getBoundingClientRect());
    const mates = on ? filter(group, (g) => g.isConnected) : [];
    const mateRects = map(mates, (el) => el.getBoundingClientRect());

    const now = ++frame;
    let live = 0;
    each(list, (el, i) => {
      const box = markRects[i];
      if (!box.width && !box.height) return;
      live++;
      let m = apply(mapGet, rings, [el]);
      if (!m) apply(mapSet, rings, [el, (m = { ring: make("hc-box"), tip: make("hc-dot"), seen: 0 })]);
      m.seen = now;
      const n = Number(el.dataset.hcChange);
      const active = n === selected || n === pointed;
      m.ring.classList.toggle("active", active);
      put(m.ring, box.left - 2, box.top - 2, box.width + 4, box.height + 4);
      const cls = active ? "hc-pin" : "hc-dot", text = active ? String(n) : "";
      if (m.tip.className !== cls) m.tip.className = cls;
      if (m.tip.textContent !== text) m.tip.textContent = text;
      put(m.tip, box.left - 2, box.top - 2);
    });
    apply(mapEach, rings, [(m, el) => {
      if (m.seen === now) return;
      m.ring.remove();
      m.tip.remove();
      apply(mapDelete, rings, [el]);
    }]);

    if (hov) put(hoverBox, hovRect.left, hovRect.top, hovRect.width, hovRect.height);
    else hoverBox.hidden = true;
    if (over) put(overBox, overRect.left, overRect.top, overRect.width, overRect.height);
    else overBox.hidden = true;
    if (into) { put(insertLine, intoRect.left, intoRect.bottom + 2, intoRect.width, 4); put(overBox, intoRect.left, intoRect.top, intoRect.width, intoRect.height); }
    else insertLine.hidden = true;
    if (drawing && drawing.box) put(drawBox, drawing.box.x, drawing.box.y, drawing.box.w, drawing.box.h);
    else drawBox.hidden = true;
    if (framing && framing.box) put(frameBox, framing.box.x, framing.box.y, framing.box.w, framing.box.h);
    else frameBox.hidden = true;
    fit(groupBoxes, mates.length, "hc-sel");
    each(mateRects, (r, i) => put(groupBoxes[i], r.left - 3, r.top - 3, r.width + 6, r.height + 6));

    fit(sames, others.length, "hc-same");
    each(otherRects, (r, i) => put(sames[i], r.left, r.top, r.width, r.height));

    // A text being edited keeps its box and loses the handles and the size.
    const grips = !!on && !editing;
    if (on) {
      selBox.classList.toggle("shared", sharedSel);
      overlay.classList.toggle("hc-shared", sharedSel);
      put(selBox, b.left - 3, b.top - 3, b.width + 6, b.height + 6);
    } else selBox.hidden = true;
    each(handles, (h, i) => {
      if (grips) put(h, b.left - 3 + (b.width + 6) * SPOTS[i][0], b.top - 3 + (b.height + 6) * SPOTS[i][1]);
      else h.hidden = true;
    });
    if (grips) {
      const text = Math.round(b.width) + " × " + Math.round(b.height);
      if (sizeTag.textContent !== text) sizeTag.textContent = text;
      put(sizeTag, b.left + b.width / 2, b.bottom + 12);
    } else sizeTag.hidden = true;

    // A guide runs from the element to what it lines up with; even spacing marks each gap that matches.
    const gx = guide && guide.x, gy = guide && guide.y, gaps = guide ? guide.gaps : [];
    if (gx) put(guideX, gx.at, gx.from, 1, gx.to - gx.from);
    else guideX.hidden = true;
    if (gy) put(guideY, gy.from, gy.at, gy.to - gy.from, 1);
    else guideY.hidden = true;
    fit(gapMarks, gaps.length, "hc-gap");
    each(gaps, (g, i) => {
      const node = gapMarks[i], cls = g.across ? "hc-gap v" : "hc-gap h", text = String(Math.round(g.hi - g.lo));
      if (node.className !== cls) node.className = cls;
      if (g.across) put(node, g.at, g.lo, 1, g.hi - g.lo);
      else put(node, g.lo, g.at, g.hi - g.lo, 1);
      if (node.dataset.gap !== text) node.dataset.gap = text;
    });

    fit(pickedBoxes, picked.length, "hc-picked");
    each(pickedRects, (r, i) => put(pickedBoxes[i], r.left, r.top, r.width, r.height));

    drawn = live > 0 || !!hov || !!on || !!guide || picked.length > 0 || !!over || !!into || !!drawing || !!framing;
    if (on) reportRect(b);
  };
  let queued = false;
  let recheck = false; // something other than the scroll position changed since the checks last ran
  // One draw per frame, however often it is asked. `quiet` is `true` only from the scroll listener: the page only
  // scrolled, so what the checks measure is as it was and they are not run again for it.
  const redraw = (quiet) => {
    if (quiet !== true) recheck = true;
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => {
      queued = false;
      applyDrag();
      draw();
      if (recheck) { recheck = false; checkSoon(); }
    });
  };

  const activate = (n, scroll) => {
    selected = n;
    redraw();
    const first = find(marks(), (el) => Number(el.dataset.hcChange) === n);
    if (scroll && first) (first.firstElementChild || first.parentElement || first).scrollIntoView({ block: "center", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
  };

  // ---- picking elements for the chat ----
  const selectorOf = (el) => {
    let all = "";
    for (let e = el; e && e.nodeType === 1 && e !== document.documentElement; e = e.parentElement) {
      if (e.id) { all = "#" + CSS.escape(e.id) + (all ? " > " + all : ""); break; }
      let part = e.localName;
      const same = e.parentElement ? filter(e.parentElement.children, (c) => c.localName === e.localName) : [];
      if (same.length > 1) part += ":nth-of-type(" + (indexOf(same, e) + 1) + ")";
      all = part + (all ? " > " + all : "");
    }
    return all;
  };
  const itemOf = (el) => {
    const mark = el.closest("[data-hc-change]") || el.querySelector("[data-hc-change]");
    return {
      path: path(),
      selector: selectorOf(el),
      text: (el.innerText || el.textContent || "").trim().replace(/\s+/g, " ").slice(0, 200),
      change: mark ? Number(mark.dataset.hcChange) : null,
    };
  };
  const setPicking = (on) => {
    picking = !!on;
    document.documentElement.classList.toggle("hc-picking", picking);
    if (!picking) { hovered = null; picked = []; }
    redraw();
  };

  on(document, "mouseover", (e) => {
    const target = e.target instanceof Element ? e.target : null;
    if (picking) { hovered = target; redraw(); return; }
    const at = pickOf(target);
    if (tool && toolFlow) { const b = blockOf(sourceOf(target), toolFlow === "page"); if (b !== flowAt) { flowAt = b; redraw(); } }
    if (at !== under) { under = at; redraw(); }
    const mark = target && target.closest("[data-hc-change]");
    const n = mark ? Number(mark.dataset.hcChange) : null;
    if (n !== pointed) { pointed = n; redraw(); }
  }, true);
  onPerson(document, "click", (e) => {
    if (!e.isTrusted || !picking || !(e.target instanceof Element)) return;
    // While picking, a click selects: links do not navigate and forms do not submit.
    e.preventDefault();
    e.stopPropagation();
    const el = e.target;
    picked = e.shiftKey ? (includes(picked, el) ? filter(picked, (p) => p !== el) : plus(picked, el)) : [el];
    redraw();
    send({ items: map(picked, itemOf), type: "hc:picked" });
  }, true);
  on(document, "mouseleave", () => { if (under || flowAt) { under = null; flowAt = null; redraw(); } });
  on(document, "submit", (e) => { if (picking) e.preventDefault(); }, true);
  on(document, "keydown", (e) => { if (picking && e.key === "Escape") setPicking(false); }, true);

  // ---- the canvas: select an element, edit its text, see style edits at once ----
  // A quick press (released within HOLD ms, moved less than MOVE px) is a plain click: links and buttons work.
  // Anything longer, a right-click, or a click on something that does nothing selects instead.
  const HOLD = 200, MOVE = 4;
  let sel = null; // the selected element
  let under = null; // the element under the pointer, which a click would select
  let flowAt = null; // the block a tool that adds to the flow of the page would add after
  let drawing = null; // a box being drawn with a tool: {x0, y0, box}
  let sharedSel = false; // it is in a template other pages use too (the admin says so)
  let selKey = ""; // the selected element's key (below), as edits are saved under it
  let selSubs = null; // for one the page's script drew: {base, kind, one}
  let selOne = false; // that drawn element alone, not every one of its kind
  let selAt = 0; // where it is among the elements its key names
  let lost = 0; // the page took the selected element away: it is let go if it does not come back soon
  let editing = null; // the element whose text is being edited, and its text before
  let before = "";
  let press = null;
  let pressHidden = false; // the last press was on an element the server could not read (inHidden): the admin says why
  // Several selected (shift-click, or a frame dragged around them): the others beside `sel`. Only elements a template
  // writes join, none inside another of them; one the page's script draws is selected alone.
  let group = [];
  let grouping = false; // select() is called for the group: it keeps it
  let framing = null; // a frame dragged out over the page, selecting what is inside it: {x0, y0, box, more}
  // Each element's key, and the elements `sel` and the group's.
  const chosen = () => { const all = [sel]; each(group, (g) => add(all, g)); return all; };
  let nudged = 0, nudgeFrom = null; // the run of arrow presses: where each element was when it began, by key
  // A run of arrow presses not saved yet (`nudgeSave`): it goes out at once, for the element it was pressed for,
  // when the selection changes or the page is left, so no press is lost.
  let nudgeSave = null;
  const flushNudge = () => { if (nudgeSave) nudgeSave(); };
  let swallow = false; // the click that ends a long press selects, it does not navigate
  let calledOff = false; // a gesture Escape called off while the button was down: its release does nothing
  const INTERACTIVE = "a[href], area[href], button, input, select, textarea, label, summary, video, audio, [contenteditable], [onclick], [role=button]";
  // Controls the visitor works with: pressing, dragging or typing in them never edits the page.
  const CONTROLS = "input, textarea, select, option, video, audio, [contenteditable], [draggable=true]";
  const inControl = (t) => t instanceof Element && !!t.closest(CONTROLS) && !(editing && editing.contains(t));
  // A field inside a shadow root reaches the document's listeners as its host: a key there is the field's.
  const inShadow = (t) => t instanceof Element && (!!t.shadowRoot || t.localName.includes("-"));
  // On the page at this width: one with no box (hidden) is not taken by a frame or Cmd+A, where nothing would show it.
  const shown = (el) => { const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0; };
  const sourceOf = (t) => {
    if (!(t instanceof Element)) return null;
    const svg = t.closest("svg");
    return (svg || t).closest("[data-hc-src]");
  };

  // ---- elements the page's own script draws ----
  // The server marks every element a template writes (data-hc-src) and the body (data-hc-body). One without a mark
  // was drawn by the page's script as it ran. It is named by the nearest marked element around it, its anchor, and
  // a selector from there, in the few spellings the server takes (canvas::check_sub): "<anchor> <selector>".
  const TAG = /^[a-z][a-z0-9-]*$/;
  const NOT_DRAWN = words("script style template link meta br wbr noscript source track option optgroup");
  const anchorOf = (el) => el.parentElement && el.parentElement.closest("[data-hc-src], [data-hc-body]");
  // Stretches of a page that came in as it was that the server could not read into elements (canvas::mark_hidden:
  // a `{{` written as text and a `}}` further on): what is in them is written in the file, not drawn, and has no
  // mark. Found once, again when the page took them away.
  let hides = null;
  const inHidden = (el) => {
    if (!(el instanceof Element)) return false;
    if (!hides || some(hides, (h) => !h[0].isConnected || !h[1].isConnected)) {
      hides = [];
      const it = document.createNodeIterator(document.documentElement, NodeFilter.SHOW_COMMENT);
      let open = null;
      for (let c; (c = it.nextNode());) {
        if (c.data === "hc:hides") open = c;
        else if (c.data === "/hc:hides" && open) { add(hides, [open, c]); open = null; }
      }
    }
    return some(hides, (h) => { const a = h[0], b = h[1]; return a.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING && !(a.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_CONTAINS) && el.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING && !el.contains(b); });
  };
  // What a press on `t` selects: the element itself when the page drew it, else the template element it is in.
  const pickOf = (t) => {
    if (!(t instanceof Element) || overlay.contains(t)) return null;
    for (let e = t.closest("svg") || t; e && e !== document.body; e = e.parentElement) {
      if (e.dataset && e.dataset.hcSrc) return e;
      if (TAG.test(e.localName) && NOT_DRAWN[e.localName] !== true && anchorOf(e) && !inHidden(e)) return e;
    }
    return null;
  };
  // Classes that say how an element is at the moment, not what kind of element it is.
  const STATE = /^(?:is-|has-)|^(?:active|selected|current|open|show|shown|hidden|visible|disabled|checked|expanded|collapsed|focus|focused|hover)$|-(?:active|selected|current|open)$/;
  const NAME = /^(?:-[-_a-zA-Z]|[_a-zA-Z])[-_a-zA-Z0-9]{0,38}$/;
  const classesOf = (e) => filter(e.classList, (c) => NAME.test(c) && !STATE.test(c), 4);
  // An id with a number in it is likely counted out by the script (row-17): drawn again, it names another.
  const idOf = (e) => (NAME.test(e.id) && !/\d/.test(e.id) ? e.id : "");
  // data- attributes and aria-label that name what an element is (data-action="save"), not which one or how it is
  // now (data-id="17", data-state="closed", aria-current="page": the other aria- attributes are states or ids).
  const STATED = /^data-(?:hc|(?:state|status|active|selected|open|opened|closed|current|checked|expanded|collapsed|visible|hidden|disabled|loading|focused|pressed|index|count|page)$)/;
  const attrsOf = (e) => map(filter(e.attributes, (a) => (a.name === "aria-label" || (/^data-[a-z][a-z0-9-]*$/.test(a.name) && !STATED.test(a.name))) && NAME.test(a.value) && !/\d/.test(a.value) && !/^(?:true|false)$/.test(a.value) && !STATE.test(a.value), 2),
    (a) => `[${a.name}="${a.value}"]`);
  // Its place among its siblings of its tag; `always`, even when it is the only one.
  const nthOf = (e, always) => {
    let n = 0, place = 0;
    each(e.parentElement.children, (c) => {
      if (c.localName !== e.localName) return;
      n++;
      if (c === e) place = n;
    });
    return n > 1 || always ? `:nth-of-type(${place})` : "";
  };
  // Its kind: its tag, classes and naming attributes; without those, the steps up to the nearest element around it
  // with a name (an id, classes, attributes), or up to its anchor. A step with classes or an id takes no attributes:
  // a script may write them for some of its views only (data-for=""), and the kind would hold in those alone. This
  // one alone: every step up to its anchor with its place among its siblings, its own always. Unique on this view is
  // not enough: the app's other views may draw more of its kind elsewhere. Null when it cannot be written so: a
  // selection then takes its anchor.
  function subsOf(el) {
    const a = anchorOf(el);
    if (!a) return null;
    const chain = [];
    for (let e = el; e !== a; e = e.parentElement) {
      if (!TAG.test(e.localName) || chain.length === 20) return null;
      add(chain, e);
    }
    const top = chain.length - 1;
    const step = (e, one) => {
      const name = ((one || e !== el) && idOf(e) ? "#" + idOf(e) : "") + join(map(classesOf(e), (c) => "." + c), "");
      return e.localName + (name || join(attrsOf(e), "")) + (one ? nthOf(e, e === el) : "");
    };
    // From the step n up to it, down to the element itself.
    const write = (n, one) => { let all = ""; for (let i = n; i >= 0; i--) all += (i < n ? " > " : "") + step(chain[i], one); return (n === top ? "> " : "") + all; };
    let k = findIndex(chain, (e) => classesOf(e).length || attrsOf(e).length || (e !== el && idOf(e)));
    if (k < 0) k = top;
    // A kind that also takes in elements of the template itself (`> div` under the body) is made longer, up to the
    // anchor; one that still does is this one alone unless asked otherwise (`wide`). One named by its tags alone
    // (`bare`) may be written by the other pages that share the anchor's template: the admin does not offer it then.
    const wide = (sub) => { try { return some(a.querySelectorAll(":scope " + sub), (e) => e.dataset.hcSrc); } catch (x) { return false; } };
    let kind = write(k, false);
    while (k < top && wide(kind)) kind = write(++k, false);
    const one = write(top, true);
    const bare = !/[.#[]/.test(kind);
    return kind.length <= 600 && one.length <= 600 ? { base: a.dataset.hcSrc || a.dataset.hcBody, kind, one, wide: wide(kind), bare } : null;
  }
  const splitKey = (key) => { const cut = key.indexOf(" "); return cut < 0 ? { base: key, sub: "" } : { base: key.slice(0, cut), sub: key.slice(cut + 1) }; };
  // Every element on the page a key names.
  const matches = (key) => {
    const k = splitKey(key), q = CSS.escape(k.base);
    if (!k.sub) return copy(document.querySelectorAll(`[data-hc-src="${q}"]`));
    const out = [];
    try { each(document.querySelectorAll(`[data-hc-src="${q}"], [data-hc-body="${q}"]`), (a) => each(a.querySelectorAll(":scope " + k.sub), (e) => add(out, e))); } catch (e) { /* not a selector */ }
    return out;
  };
  const keyOf = (el) => { if (el.dataset.hcSrc) return el.dataset.hcSrc; const s = subsOf(el); return s ? s.base + " " + s.one : ""; };
  // The words of a drawn element, when the page wrote them as one piece: those are what can be found in its files.
  const textOnly = (el) => el.childNodes.length === 1 && el.firstChild.nodeType === 3 && !!el.firstChild.data.trim();
  const drawnAt = (x, y) => { const p = pickOf(document.elementFromPoint(x, y)); return !!p && !p.dataset.hcSrc; };
  // How drawn elements look while the page is open: a style sheet of the frame's own, never their style attribute,
  // which the script drawing them again would not keep. The rules for one element come after those of its kind.
  const looks = create(null); // key -> (property -> value), objects without a prototype, in the order written
  const sheet = document.createElement("style");
  const render = () => {
    // As the server ranks them when it writes them into the page (canvas::bake): a kind first, one alone (the one
    // with a place) after it.
    let text = "";
    for (let alone = 0; alone < 2; alone++) for (const key in looks) {
      const k = splitKey(key), m = looks[key];
      if (k.sub.includes(":nth-of-type(") !== (alone === 1)) continue;
      let rules = "";
      for (const prop in m) rules += (rules ? "; " : "") + `${prop}: ${m[prop]} !important`;
      if (!rules) continue;
      const q = CSS.escape(k.base);
      text += (text ? "\n" : "") + `[data-hc-src="${q}"] ${k.sub}, [data-hc-body="${q}"] ${k.sub} { ${rules} }`;
    }
    sheet.textContent = text;
    // Right after the server's sheet of edits (which may stand in the body), where a publish writes them: it shows
    // what is being changed now over what is kept, and a style the page's script adds later still comes after it.
    if (!sheet.isConnected) {
      const kept = document.querySelectorAll("style[data-hc-canvas]");
      if (kept.length) kept[kept.length - 1].after(sheet);
      else (document.head || document.documentElement).appendChild(sheet);
    }
  };
  const paint = (key, prop, v) => {
    let m = looks[key];
    if (!m) looks[key] = m = create(null);
    if (!v) delete m[prop];
    else if (CSS.supports(prop, v)) m[prop] = v;
    render();
  };
  // A look for every element a key names: written into a template element's own style, a drawn one's into the sheet.
  // The key is kept as one the canvas changed in this load: the checks measure it at once, as they do the elements
  // the server marks as edited (`data-hc`), which it does only when the page loads again.
  const touched = create(null);
  const setProp = (key, prop, v) => {
    touched[key] = true;
    return key.includes(" ") ? paint(key, prop, v) : setAll(matches(key), prop, v);
  };
  // The element a message from the admin names: the selected one when it is that key's.
  const elOf = (key) => (sel && sel.isConnected && selKey === key ? sel : nth(matches(key), 0));
  const STYLE = ["color", "backgroundColor", "fontSize", "fontWeight", "fontStyle", "textDecorationLine", "textAlign", "lineHeight", "borderRadius", "boxShadow", "fontFamily",
    "letterSpacing", "opacity", "borderTopWidth", "borderTopColor", "borderTopStyle", "paddingTop", "paddingRight", "paddingBottom", "paddingLeft", "marginTop", "marginBottom",
    "rowGap", "rotate", "translate", "overflowX", "backgroundImage", "objectFit", "objectPosition", "aspectRatio", "filter", "zIndex", "display"];
  // What people call an element, for the path from it up to the page: its tag, and a few of its words.
  const nameOf = (el) => ({ src: keyOf(el), tag: el.localName, text: el.children.length ? "" : (el.textContent || "").trim().replace(/\s+/g, " ").slice(0, 24) });
  // The elements around one, nearest first: each can be selected in its place (a block covered by what is in it).
  const parentOf = (el) => { for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) if (pickOf(p) === p) return p; return null; };
  const pathOf = (el) => { const out = []; for (let p = parentOf(el); p && out.length < 8; p = parentOf(p)) { const n = nameOf(p); if (n.src) add(out, n); } return out; };
  const childOf = (el) => find(el.children, (c) => pickOf(c) === c) || el.querySelector("[data-hc-src]");
  // The block an element is part of, where the page's flow goes on after it: the one whose parent holds blocks.
  const HOLDERS = words("body main section article header footer aside div form");
  // `page`: the outermost one, a part of the page itself (a new section goes between the page's sections, not into
  // a card that was pointed at).
  const blockOf = (el, page) => {
    let at = null;
    for (let e = el; e && e !== document.body; e = e.parentElement) {
      if (!e.dataset || !e.dataset.hcSrc) continue;
      if (page && e.localName === "main" && at) break;
      at = e;
      if (!page && e.parentElement && HOLDERS[e.parentElement.localName] === true && getComputedStyle(e).display !== "inline") break;
    }
    return at;
  };
  const rectOfSel = () => {
    const b = sel.getBoundingClientRect();
    return { x: b.left, y: b.top, w: b.width, h: b.height };
  };
  let lastRect = "";
  // `b` is the selection's box as draw() has just measured it: it is not measured a second time.
  function reportRect(b) {
    if (!sel) return;
    const key = Math.round(b.left) + "," + Math.round(b.top) + "," + Math.round(b.width) + "," + Math.round(b.height);
    if (key !== lastRect) { lastRect = key; send({ type: "hc:rect", rect: { x: b.left, y: b.top, w: b.width, h: b.height } }); }
  }
  const styleOf = (el) => { const cs = getComputedStyle(el), style = create(null); each(STYLE, (k) => { style[k] = cs[k]; }); return style; };
  // Selects `el` (a drawn one: its kind, or itself alone when `one` says so) and returns what it selected: its anchor
  // for a drawn element that cannot be named, nothing when that anchor is the body.
  function select(el, menu, one) {
    if (!el || !el.dataset) return;
    flushNudge();
    if (!grouping) group = [];
    const subs = el.dataset.hcSrc ? null : subsOf(el);
    if (!el.dataset.hcSrc && !subs) { const a = anchorOf(el); return a && a.dataset.hcSrc ? select(a, menu) : undefined; }
    if (editing && editing !== el) finishEdit(true);
    if (sel !== el) sharedSel = false;
    sel = el;
    selSubs = subs;
    selOne = !!subs && (one ?? subs.wide);
    selKey = subs ? subs.base + " " + (selOne ? subs.one : subs.kind) : el.dataset.hcSrc;
    const same = matches(selKey);
    selAt = Math.max(0, indexOf(same, el));
    clearTimeout(lost);
    lost = 0;
    lastRect = "";
    const style = styleOf(el);
    // On a record's own page (the server marks that record's texts there) an edit is of this one record first.
    const own = !!document.querySelector("[data-hc-own]");
    const img = el.localName === "img" ? { w: el.naturalWidth, h: el.naturalHeight, src: el.getAttribute("src") || "" } : null;
    // Drawn: how many of its kind the page shows, whether this one alone is meant, and whether its words are one
    // piece (the only words the canvas can look for in the page's files).
    // `el` is which one it is, whichever of the two is meant.
    const drawn = subs ? { kinds: matches(subs.base + " " + subs.kind).length, one: selOne, write: textOnly(el), el: subs.base + " " + subs.one, bare: subs.bare } : null;
    send({ type: "hc:select", src: selKey, tag: el.localName, field: fieldOf(el), text: (el.innerText || "").trim().slice(0, 200), rect: rectOfSel(), style, menu: menu || null, own,
      path: pathOf(el), child: !!childOf(el), img, same: same.length, view: { w: innerWidth, h: innerHeight }, drawn, hidden: pressHidden,
      group: map(group, (g) => ({ src: g.dataset.hcSrc, tag: g.localName, text: (g.innerText || "").trim().slice(0, 60) })) });
    pressHidden = false;
    redraw();
    return el;
  }
  // `drop`: the selection went because the page took its element away, not by the person: an edit in it is dropped.
  function deselect(tell, drop) {
    flushNudge();
    if (editing) finishEdit(!drop);
    clearTimeout(lost);
    lost = 0;
    group = [];
    if (!sel) return;
    sel = null;
    selSubs = null;
    selKey = "";
    redraw();
    if (tell) send({ type: "hc:deselect" });
  }
  // Lines up all that is selected: by the leftmost left edge, the middle of them all, the rightmost right edge, and so
  // on down. One hc:move for them all.
  function alignAll(how) {
    flushNudge();
    const els = chosen(), rects = map(els, (el) => el.getBoundingClientRect());
    let lo = Infinity, hi = -Infinity;
    const across = how === "left" || how === "center" || how === "right";
    each(rects, (r) => { lo = Math.min(lo, across ? r.left : r.top); hi = Math.max(hi, across ? r.right : r.bottom); });
    const moves = map(els, (el, i) => {
      const r = rects[i], key = i ? el.dataset.hcSrc : selKey, t = getT(el);
      const size = across ? r.width : r.height, at = across ? r.left : r.top;
      const want = how === "left" || how === "top" ? lo : how === "right" || how === "bottom" ? hi - size : (lo + hi) / 2 - size / 2;
      const d = Math.round(want - at);
      const n = across ? [t[0] + d, t[1]] : [t[0], t[1] + d];
      setProp(key, "translate", `${n[0]}px ${n[1]}px`);
      return { src: key, tag: el.localName, x: n[0], y: n[1], from: t };
    });
    redraw();
    // Only what moved is saved: one already in line is no change.
    const moved = filter(moves, (m) => m.x !== m.from[0] || m.y !== m.from[1]);
    if (!moved.length) return;
    const m0 = moved[0];
    send({ type: "hc:move", src: m0.src, tag: m0.tag, x: m0.x, y: m0.y, from: m0.from, also: filter(moved, (m, i) => i > 0) });
  }
  // Several selected at once: `els` in that order, the first the one the bar and the handles are for.
  // One element for each place in the files: the cards of a list are one place, and an edit of one is of them all.
  function selectAll(els) {
    // Words being written end first: keys then go to what is selected, not into the words.
    if (editing) finishEdit(true);
    const seen = create(null), one = [];
    each(els, (e) => {
      const key = e === sel ? selKey : e.dataset.hcSrc;
      if (key in seen) return;
      seen[key] = true;
      add(one, e);
    });
    if (!one.length) return deselect(true);
    group = filter(one, (e, i) => i > 0);
    grouping = true;
    try { select(one[0]); } finally { grouping = false; }
  }
  // Shift and a click: the element joins what is selected, or leaves it. Only an element a template writes, and not
  // one inside another that is selected or around it.
  function toggle(el) {
    if (!sel || !el.dataset.hcSrc || !sel.dataset.hcSrc) return select(el);
    const all = chosen(), key = el.dataset.hcSrc;
    // Clicked again (or another card of the same list): it leaves.
    if (some(all, (e) => (e === sel ? selKey : e.dataset.hcSrc) === key)) return selectAll(filter(all, (e) => (e === sel ? selKey : e.dataset.hcSrc) !== key));
    if (some(all, (e) => e.contains(el) || el.contains(e))) return;
    add(all, el);
    selectAll(all);
  }
  // The page drew the selected element again, or took it away: the selection follows it by its key, and lets go
  // only when, a moment later, nothing on the page answers to that key any more.
  function refind() {
    const el = (selSubs && nth(matches(selSubs.base + " " + selSubs.one), 0)) || nth(matches(selKey), selAt) || nth(matches(selKey), 0);
    if (editing && !editing.isConnected) {
      // Words being written when the page drew them again go on being written in what it drew in their place, the
      // caret where it was. With nothing in their place the edit ends without the person: it is dropped.
      const text = editNode && el && textOnly(el) ? plainText(editing) : null;
      const at = caret;
      finishEdit(false);
      if (text != null) {
        startEdit(el);
        editNode.data = text;
        if (at) getSelection().setBaseAndExtent(editNode, Math.min(at[0], text.length), editNode, Math.min(at[1], text.length));
      }
    }
    if (el) {
      clearTimeout(lost);
      lost = 0;
      sel = el;
    } else if (!lost) {
      lost = setTimeout(() => {
        lost = 0;
        if (sel && !sel.isConnected) refind();
        if (sel && !sel.isConnected) deselect(true, true);
      }, 1000);
    }
  }
  // The text as written, line breaks as "\n": not innerText, which applies text-transform (an uppercase style
  // would be saved as capitals).
  const plainText = (el) => { let all = ""; each(el.childNodes, (n) => { all += n.nodeName === "BR" ? "\n" : n.nodeType === 3 ? n.data : n.nodeType === 1 ? n.textContent : ""; }); return all; };
  const setPlain = (el, text) => {
    el.textContent = "";
    each(text.split("\n"), (line, i) => {
      if (i) el.appendChild(document.createElement("br"));
      el.appendChild(document.createTextNode(line));
    });
  };
  // What may sit inside a text that is still edited in place: words made bold, slanted, linked and the like. The
  // words change; what wraps them stays, and nothing new can be made inside (no Enter, no pasted markup).
  const INLINE = words("a b strong i em u s small mark code span sup sub abbr time q cite kbd");
  const textNodes = (el) => { const out = []; const w = document.createTreeWalker(el, NodeFilter.SHOW_TEXT); while (w.nextNode()) add(out, w.currentNode); return out; };
  let mixed = false; // the element being edited holds inline elements: its text is sent piece by piece
  let piecesBefore = [];
  let wasEmpty = false; // it showed a record's field that had nothing in it yet (the server marks those)
  let editKey = ""; // the key of the element being edited
  let editNode = null; // a drawn element's own text node, and what it held: the script goes on writing into it
  let rawBefore = "";
  let editHost = null; // the drawn element that node belongs in
  // Where the caret stood in a drawn text being written, as counts of characters: once the page has drawn the text
  // again, the old one is gone and the selection with it.
  let caret = null;
  const offsetIn = (el, node, off) => { const r = document.createRange(); r.selectNodeContents(el); r.setEnd(node, off); return String(r).length; };
  on(document, "selectionchange", () => {
    const s = getSelection();
    if (editNode && editing?.isConnected && s.rangeCount && editing.contains(s.anchorNode) && editing.contains(s.focusNode)) caret = [offsetIn(editing, s.anchorNode, s.anchorOffset), offsetIn(editing, s.focusNode, s.focusOffset)];
  });
  // The record and field an element shows and nothing else (the server says so): a text typed there is that field.
  const fieldOf = (el) => el.dataset.hcField || "";
  // An element of a record's rich text: what a person writes, paragraph after paragraph.
  const inBody = (el) => (el.dataset.hcSrc || "").startsWith("_hc/r/");
  // Paragraphs, headings and items a page writes: Enter there begins the next paragraph too.
  const PARAGRAPHS = words("p li h1 h2 h3 h4 h5 h6 blockquote");
  // Ended with Enter there, a text is followed by the next paragraph: the admin adds it and says which to go on in.
  const goesOn = (el, enter) => !!enter && (inBody(el) || !!fieldOf(el) || PARAGRAPHS[el.localName] === true);
  // A paragraph begun and left with nothing in it is taken out again.
  const dropsEmpty = (el) => inBody(el) || el.localName === "p" || el.localName === "li";
  function startEdit(el) {
    if (!el.dataset.hcSrc) {
      // A double click lands on a text the click before it began to edit.
      if (editing && editHost === el) return;
      // Words the page's script wrote in pieces cannot be looked for in its files: the admin says so.
      if (!textOnly(el)) return send({ type: "hc:text", src: selKey, refused: "pieces", was: (el.textContent || "").trim().replace(/\s+/g, " ").slice(0, 200) });
      editHost = el;
      editNode = el.firstChild;
      caret = null;
      rawBefore = editNode.data;
      // Safari lets nobody write in a button itself: its words are written in a span of their own while it lasts.
      if (el.localName === "button") {
        el = document.createElement("span");
        editHost.replaceChildren(el);
        el.appendChild(editNode);
      }
    } else editNode = null;
    editKey = el.dataset.hcSrc || selKey;
    const kids = copy(el.querySelectorAll("*"));
    mixed = some(kids, (c) => c.localName !== "br");
    if (mixed && !every(kids, (c) => INLINE[c.localName] === true && !c.querySelector("br"))) return;
    editing = el;
    // The file's own line wraps and indentation are in the text too. Where the page draws them as one space they
    // are made one space before the edit begins, and none at the ends: else each would be saved as a line break
    // someone typed.
    const space = getComputedStyle(el).whiteSpace;
    if (!mixed && (space === "normal" || space === "nowrap")) {
      each(copy(el.childNodes), (n) => {
        if (n.nodeType !== 3) return;
        let text = n.data.replace(/[ \t\n\r\f]+/g, " ");
        if (!n.previousSibling || n.previousSibling.nodeName === "BR") text = text.replace(/^ /, "");
        if (!n.nextSibling || n.nextSibling.nodeName === "BR") text = text.replace(/ $/, "");
        if (text !== n.data) n.data = text;
      });
    }
    before = plainText(el);
    piecesBefore = map(textNodes(el), (n) => n.data);
    wasEmpty = el.hasAttribute("data-hc-empty");
    el.removeAttribute("data-hc-empty");
    el.setAttribute("data-hc-editing", "");
    el.contentEditable = mixed ? "true" : "plaintext-only";
    el.focus();
    const r = document.createRange();
    r.selectNodeContents(el);
    const s = getSelection();
    s.removeAllRanges();
    s.addRange(r);
    redraw();
  }
  function finishEdit(keep, enter) {
    const el = editing;
    if (!el) return;
    editing = null;
    el.removeAttribute("data-hc-editing");
    el.removeAttribute("contenteditable");
    if (wasEmpty && !plainText(el).trim()) el.setAttribute("data-hc-empty", "");
    if (mixed) {
      const now = map(textNodes(el), (n) => n.data);
      const same = now.length === piecesBefore.length && every(now, (t, i) => t === piecesBefore[i]);
      // Something but the words changed (a piece emptied away, markup made): put it back as it was.
      if (!keep || same || now.length !== piecesBefore.length) { if (!same) each(textNodes(el), (n, i) => { n.data = nth(piecesBefore, i) ?? ""; }); if (keep && !same) send({ type: "hc:text", src: editKey, refused: true }); }
      else send({ type: "hc:text", src: editKey, pieces: now, text: plainText(el), was: before, field: fieldOf(el), next: goesOn(el, enter) });
      redraw();
      return;
    }
    const text = plainText(el).replace(/\n$/, "");
    if (editNode) {
      // The script's own text node goes back as it was. What was typed shows once the page's file has it and the
      // page loads again; refused, nothing on the page says otherwise.
      editHost.replaceChildren(editNode);
      editNode.data = rawBefore;
      editNode = null;
      if (keep && text !== before) send({ type: "hc:text", src: editKey, text, was: before, field: "", next: false, page: FILE, el: keyOf(editHost) });
      redraw();
      return;
    }
    // A paragraph of a record's text begun and left with nothing in it is taken out again.
    if (dropsEmpty(el) && !fieldOf(el) && !text.trim() && !before.trim()) send({ type: "hc:text", src: editKey, text: "", was: "", field: "" });
    else if (!keep || text === before) {
      if (!keep) setPlain(el, before);
      // Nothing changed, but Enter still goes on to the next paragraph.
      else if (goesOn(el, enter) && !fieldOf(el)) send({ type: "hc:text", src: editKey, text, was: before, field: "", next: true });
    }
    else send({ type: "hc:text", src: editKey, text, was: before, field: fieldOf(el), next: goesOn(el, enter) });
    redraw();
  }
  // Inside a mixed text, only words go in: pasted markup becomes its text, and Enter ends the edit.
  onPerson(document, "paste", (e) => {
    if (!e.isTrusted || !editing || !mixed) return;
    e.preventDefault();
    document.execCommand("insertText", false, (e.clipboardData?.getData("text/plain") || "").replace(/\s*\n\s*/g, " "));
  }, true);
  on(document, "beforeinput", (e) => {
    if (editing && mixed && /^format|^insertParagraph|^insertLineBreak/.test(e.inputType)) e.preventDefault();
  }, true);
  // Dragging moves an element (translate), a handle resizes it (width/height). Both apply at once to every
  // element from the same template line; the admin saves them for the width being looked at.
  let drag = null; // {kind: "move"|"size", el, key, same, was, at, x0, y0, t0, t, w0, h0, dir, rect0, lines}
  let guide = null; // what a gesture snaps to now: {x, y, gaps}; a line is {at, from, to}, either null
  // Two numbers: "10px 4px", or "none".
  const pair = (text) => { const t = text.split(" "); return [parseFloat(t[0]) || 0, t.length > 1 ? parseFloat(t[1]) || 0 : 0]; };
  const getT = (el) => pair(el.style.translate || getComputedStyle(el).translate || "none");
  const setAll = (els, prop, v) => each(els, (e) => e.style.setProperty(prop, v, "important"));
  // What a drag writes into an element's own style, and what stood there before it began (value and priority):
  // a gesture that is called off puts exactly that back, and takes off what was not there.
  const DRAGGED = ["translate", "width", "height", "max-width", "box-sizing"];
  const inlineOf = (els) => map(els, (e) => map(DRAGGED, (p) => [e.style.getPropertyValue(p), e.style.getPropertyPriority(p)]));
  const restore = (els, was) => each(els, (e, i) => each(DRAGGED, (p, k) => {
    if (was[i][k][0]) e.style.setProperty(p, was[i][k][0], was[i][k][1]);
    else e.style.removeProperty(p);
  }));
  // A drawn element's drag writes into the sheet, under its key; a template element's into each one's style.
  const begin = (key, same) => (key.includes(" ") ? assign(create(null), looks[key]) : inlineOf(same));
  const dragSet = (d, prop, v) => {
    if (prop === "translate") d.t = pair(v);
    return d.key.includes(" ") ? paint(d.key, prop, v) : setAll(d.same, prop, v);
  };
  const putBack = (d) => {
    if (d.key.includes(" ")) { looks[d.key] = d.was; render(); } else restore(d.same, d.was);
    each(d.mates || [], (m) => restore(m.same, m.was));
  };
  // The others selected, as a drag of them all begins: each moves by what the one pressed moves.
  const matesOf = () => map(group, (g) => { const key = g.dataset.hcSrc, same = matches(key); return rec({ key, tag: g.localName, same, was: inlineOf(same), t0: getT(g), t: null }); });
  // The pointer may report several times between two frames: only where it is when the frame is drawn is
  // written, once, to the elements found when the drag began (redraw runs this before it draws).
  function applyDrag() {
    const d = drag;
    if (!d || !d.at) return;
    const { x, y, free, centre, shift } = d.at;
    d.at = null;
    let dx = x - d.x0, dy = y - d.y0;
    const r = d.rect0, L = d.lines;
    if (d.kind === "move") {
      // Cmd (Ctrl off a Mac) turns snapping off.
      let sx = null, sy = null;
      if (!free) {
        sx = snapTo([r.left + dx, r.left + r.width / 2 + dx, r.right + dx], L, "xs");
        sy = snapTo([r.top + dy, r.top + r.height / 2 + dy, r.bottom + dy], L, "ys");
        // Spaced evenly among its siblings: before anything farther off, and before a sibling's edge that is not
        // nearer.
        const m = shifted(r, dx, dy);
        const ex = evenGap(m, L.sibs, false), ey = evenGap(m, L.sibs, true);
        if (ex && (!sx || sx.far || Math.abs(ex.d) < Math.abs(sx.d))) sx = ex;
        if (ey && (!sy || sy.far || Math.abs(ey.d) < Math.abs(sy.d))) sy = ey;
      }
      if (sx) dx += sx.d;
      if (sy) dy += sy.d;
      guide = guideOf(shifted(r, dx, dy), sx, sy);
      dragSet(d, "translate", `${fix(d.t0[0] + dx, sx)}px ${fix(d.t0[1] + dy, sy)}px`);
      each(d.mates || [], (m) => {
        m.t = [fix(m.t0[0] + dx, sx), fix(m.t0[1] + dy, sy)];
        setAll(m.same, "translate", `${m.t[0]}px ${m.t[1]}px`);
      });
    } else {
      const dir = d.dir;
      // The edge pulled snaps as a moved one does.
      let sx = free ? null : dir.includes("e") ? snapTo([r.right + dx], L, "xs") : dir.includes("w") ? snapTo([r.left + dx], L, "xs") : null;
      let sy = free ? null : dir.includes("s") ? snapTo([r.bottom + dy], L, "ys") : dir.includes("n") ? snapTo([r.top + dy], L, "ys") : null;
      if (sx) dx += sx.d;
      if (sy) dy += sy.d;
      // With Alt, from the centre: the opposite edge moves as far the other way.
      const k = centre ? 2 : 1;
      let w = dir.includes("e") ? d.w0 + k * dx : dir.includes("w") ? d.w0 - k * dx : null;
      let h = dir.includes("s") ? d.h0 + k * dy : dir.includes("n") ? d.h0 - k * dy : null;
      // A picture keeps its proportions from a corner, unless Shift frees them: the side pulled the farther leads,
      // and the other follows (its own snap no longer holds).
      if (w != null && h != null && d.ratio && !shift) {
        if (Math.abs(w / d.w0 - 1) >= Math.abs(h / d.h0 - 1)) { h = w / d.ratio; sy = null; } else { w = h * d.ratio; sx = null; }
      }
      // Said once for the whole drag: these two do not change from frame to frame.
      if (!d.began) {
        d.began = true;
        dragSet(d, "box-sizing", "border-box");
        if (w != null) dragSet(d, "max-width", "none");
      }
      if (w != null) { d.w = Math.max(8, fix(w, sx)); dragSet(d, "width", d.w + "px"); }
      if (h != null) { d.h = Math.max(8, fix(h, sy)); dragSet(d, "height", d.h + "px"); }
      // Pulling a left or top handle keeps the opposite edge where it was; from the centre, the centre stays.
      const gw = w != null ? d.w0 - d.w : 0, gh = h != null ? d.h0 - d.h : 0;
      const tx = d.t0[0] + (centre ? gw / 2 : dir.includes("w") ? gw : 0);
      const ty = d.t0[1] + (centre ? gh / 2 : dir.includes("n") ? gh : 0);
      if (tx !== d.t0[0] || ty !== d.t0[1]) dragSet(d, "translate", `${fix(tx, sx || centre)}px ${fix(ty, sy || centre)}px`);
      const left = r.left + tx - d.t0[0], top = r.top + ty - d.t0[1];
      guide = guideOf(rec({ left, top, right: left + (w != null ? d.w : d.w0), bottom: top + (h != null ? d.h : d.h0) }), sx, sy);
    }
  }
  // A place snapped to a line is kept to the hundredth, as the server keeps it: it lands on the line, not a part of a
  // pixel beside it. Free, it is kept to the pixel.
  const fix = (v, exact) => (exact ? Math.round(v * 100) / 100 : Math.round(v));
  const shifted = (r, dx, dy) => rec({ left: r.left + dx, right: r.right + dx, top: r.top + dy, bottom: r.bottom + dy });
  const SNAP = 6;
  // What a gesture snaps to, each line with the box it comes from: near, the element's siblings, the nearest first
  // (of two lines as near, the guide goes to the nearer sibling), then what holds them (its edges, its centre, the
  // inside of its padding); far, anything else marked in view. `sibs`: the siblings' boxes, for even spacing.
  function snapLines(el, same) {
    const near = rec({ xs: [], ys: [] }), far = rec({ xs: [], ys: [] }), sibs = [];
    const seen = (b) => b.width > 0 && b.height > 0 && b.bottom >= 0 && b.top <= innerHeight;
    const lines = (to, b) => {
      add(to.xs, rec({ at: b.left, b })); add(to.xs, rec({ at: b.left + b.width / 2, b })); add(to.xs, rec({ at: b.right, b }));
      add(to.ys, rec({ at: b.top, b })); add(to.ys, rec({ at: b.top + b.height / 2, b })); add(to.ys, rec({ at: b.bottom, b }));
    };
    const up = el.parentElement;
    if (up && up !== document.documentElement) {
      const e = el.getBoundingClientRect();
      const apart = (s) => Math.max(0, s.left - e.right, e.left - s.right) + Math.max(0, s.top - e.bottom, e.top - s.bottom);
      each(up.children, (o) => {
        if (o === el || o === overlay || includes(same, o)) return;
        const s = o.getBoundingClientRect();
        if (seen(s)) add(sibs, s);
      });
      // ponytail: picked nearest first one at a time, for the few siblings an element has.
      const left = copy(sibs);
      while (left.length) {
        let k = 0;
        each(left, (s, i) => { if (apart(s) < apart(left[k])) k = i; });
        lines(near, left[k]);
        left[k] = left[left.length - 1];
        left.length -= 1;
      }
      const b = up.getBoundingClientRect();
      if (seen(b)) {
        lines(near, b);
        const cs = getComputedStyle(up), px = (v) => parseFloat(v) || 0;
        const l = b.left + px(cs.borderLeftWidth) + px(cs.paddingLeft), rt = b.right - px(cs.borderRightWidth) - px(cs.paddingRight);
        const t = b.top + px(cs.borderTopWidth) + px(cs.paddingTop), bt = b.bottom - px(cs.borderBottomWidth) - px(cs.paddingBottom);
        if (l > b.left) add(near.xs, rec({ at: l, b }));
        if (rt < b.right) add(near.xs, rec({ at: rt, b }));
        if (t > b.top) add(near.ys, rec({ at: t, b }));
        if (bt < b.bottom) add(near.ys, rec({ at: bt, b }));
      }
    }
    let n = 0;
    const all = document.querySelectorAll("[data-hc-src]");
    for (let i = 0; i < all.length && n <= 400; i++) {
      const o = all[i];
      if (includes(same, o) || el.contains(o) || o === up || o.parentElement === up) continue;
      const b = o.getBoundingClientRect();
      if (!seen(b)) continue;
      n++;
      lines(far, b);
    }
    return rec({ near, far, sibs });
  }
  const nearest = (edges, lines) => {
    let best = null;
    each(edges, (e) => each(lines, (l) => {
      const d = l.at - e;
      if (Math.abs(d) <= SNAP && (!best || Math.abs(d) < Math.abs(best.d))) best = rec({ d, at: l.at, b: l.b, far: false });
    }));
    return best;
  };
  // The element's own neighbourhood first: anything else only where nothing of it is in reach.
  const snapTo = (edges, L, axis) => {
    const best = nearest(edges, L.near[axis]);
    if (best) return best;
    const far = nearest(edges, L.far[axis]);
    if (far) far.far = true;
    return far;
  };
  // Even spacing in a row of the element's siblings (`col`: a column): the gap before it as wide as the gap after it,
  // or as one between two others side by side. The nearest in reach, with the gaps to mark.
  function evenGap(m, sibs, col) {
    const lo = col ? "top" : "left", hi = col ? "bottom" : "right", c0 = col ? "left" : "top", c1 = col ? "right" : "bottom";
    const row = filter(sibs, (s) => s[c0] < m[c1] && s[c1] > m[c0], 50);
    let before = null, after = null;
    each(row, (s) => {
      if (s[hi] <= m[lo] + SNAP && (!before || s[hi] > before[hi])) before = s;
      if (s[lo] >= m[hi] - SNAP && (!after || s[lo] < after[lo])) after = s;
    });
    if (!before && !after) return null;
    const size = m[hi] - m[lo];
    const mid = (a, b) => (Math.max(a[c0], b[c0]) + Math.min(a[c1], b[c1])) / 2;
    const gap = (a, b, at) => rec({ lo: a, hi: b, at, across: col });
    let best = null;
    const tryAt = (to, gaps) => {
      const d = to - m[lo];
      if (Math.abs(d) <= SNAP && (!best || Math.abs(d) < Math.abs(best.d))) best = rec({ d, gaps, far: false });
    };
    if (before && after) {
      const g = (after[lo] - before[hi] - size) / 2;
      if (g > 0) tryAt(before[hi] + g, [gap(before[hi], before[hi] + g, mid(before, m)), gap(after[lo] - g, after[lo], mid(after, m))]);
    }
    each(row, (s) => each(row, (o) => {
      const g = o[lo] - s[hi];
      if (o === s || g <= 0 || (s === before && o === after) || some(row, (x) => x !== s && x !== o && x[lo] >= s[hi] && x[hi] <= o[lo])) return;
      const pair = gap(s[hi], o[lo], mid(s, o));
      if (before) tryAt(before[hi] + g, [pair, gap(before[hi], before[hi] + g, mid(before, m))]);
      if (after) tryAt(after[lo] - g - size, [pair, gap(after[lo] - g, after[lo], mid(after, m))]);
    }));
    return best;
  }
  // A guide runs between the element and what it lines up with, not across the page.
  const guideOf = (m, sx, sy) => {
    if (!sx && !sy) return null;
    const g = rec({ x: null, y: null, gaps: [] });
    if (sx && sx.gaps) each(sx.gaps, (v) => add(g.gaps, v));
    else if (sx) g.x = rec({ at: sx.at, from: Math.min(m.top, sx.b.top), to: Math.max(m.bottom, sx.b.bottom) });
    if (sy && sy.gaps) each(sy.gaps, (v) => add(g.gaps, v));
    else if (sy) g.y = rec({ at: sy.at, from: Math.min(m.left, sy.b.left), to: Math.max(m.right, sy.b.right) });
    return g;
  };
  onPerson(document, "pointerdown", (e) => {
    if (!e.isTrusted) return;
    calledOff = false;
    // A press on the page: what the admin has open over it (a menu) closes, as it would for a press beside it.
    if (e.button === 0) send({ type: "hc:down" });
    if (tool && e.button === 0 && !picking) {
      // With a tool, a press begins a box: let go at once and the element is added there at its own size,
      // drag and it is added at the size drawn.
      e.preventDefault();
      drawing = rec({ x0: e.clientX, y0: e.clientY, box: null });
      return;
    }
    if (picking || tool || e.button !== 0 || editing && editing.contains(e.target)) return;
    pressHidden = inHidden(e.target);
    // An open modal dialog makes everything outside it inert, the handles too: the press goes to the dialog. A
    // handle is then found where it shows.
    const near = (h) => { const r = h.getBoundingClientRect(); return !h.hidden && Math.abs(e.clientX - (r.left + r.right) / 2) <= 6 && Math.abs(e.clientY - (r.top + r.bottom) / 2) <= 6; };
    const handle = (e.target instanceof Element && e.target.closest(".hc-handle")) || (sel && find(handles, near));
    if (handle && sel) {
      e.preventDefault();
      const b = sel.getBoundingClientRect();
      const same = matches(selKey);
      drag = rec({ kind: "size", el: sel, key: selKey, same, was: begin(selKey, same), dir: handle.dataset.dir, x0: e.clientX, y0: e.clientY, t0: getT(sel), w0: b.width, h0: b.height, rect0: b, lines: snapLines(sel, same),
        ratio: /^(img|video|svg)$/.test(sel.localName) && b.height > 0 ? b.width / b.height : 0 });
      return;
    }
    // A form field takes a quick press for typing; held, it is selected like any element. Dragged, it selects text.
    // (A select's own menu takes the press as it begins, so a select is selected with a right click; showPicker()
    // in its place is refused in this frame, which is another origin.)
    // Only fields one types in: a checkbox, a button or a file field keeps its click however long it is held.
    const typed = e.target instanceof Element && e.target.closest("input, textarea");
    const field = !!typed && (typed.localName === "textarea" || /^(?:text|search|email|url|tel|password|number|date|datetime-local|month|week|time)$/.test(typed.type));
    if (inControl(e.target) && !field) return;
    const el = pickOf(e.target);
    press = rec({ x: e.clientX, y: e.clientY, t: performance.now(), el, key: el ? keyOf(el) : "", target: e.target, field });
    // Pressed on the page around its elements, or with Shift: dragged, a frame selects what is inside it.
    framing = (!el || e.shiftKey) && !field ? rec({ x0: e.clientX, y0: e.clientY, box: null, more: e.shiftKey }) : null;
  }, true);
  onPerson(document, "pointermove", (e) => {
    if (!e.isTrusted) return;
    if (drawing) {
      e.preventDefault();
      const far = Math.hypot(e.clientX - drawing.x0, e.clientY - drawing.y0) > MOVE;
      // A block added to the flow takes its place and size from the page: it is not drawn.
      if (!toolFlow && (far || drawing.box)) {
        let w = Math.abs(e.clientX - drawing.x0), h = Math.abs(e.clientY - drawing.y0);
        // Shift keeps it square.
        if (e.shiftKey) w = h = Math.max(w, h);
        drawing.box = { x: e.clientX < drawing.x0 ? drawing.x0 - w : drawing.x0, y: e.clientY < drawing.y0 ? drawing.y0 - h : drawing.y0, w, h };
        const text = Math.round(w) + " × " + Math.round(h);
        if (drawBox.dataset.size !== text) drawBox.dataset.size = text;
        redraw();
      }
      return;
    }
    if (framing && (framing.box || Math.hypot(e.clientX - framing.x0, e.clientY - framing.y0) > MOVE)) {
      e.preventDefault();
      press = null;
      framing.box = { x: Math.min(framing.x0, e.clientX), y: Math.min(framing.y0, e.clientY), w: Math.abs(e.clientX - framing.x0), h: Math.abs(e.clientY - framing.y0) };
      redraw();
      return;
    }
    if (press && press.field && Math.hypot(e.clientX - press.x, e.clientY - press.y) > MOVE) press = null;
    if (press && !drag && press.el && Math.hypot(e.clientX - press.x, e.clientY - press.y) > MOVE) {
      // What the press selects is what moves: a drawn element that cannot be named gives way to its anchor; under
      // the body, nothing does.
      // Pressed on one of several selected, or on something inside one: they all move, the bar's own leading.
      const together = group.length > 0 && some(chosen(), (c) => c === press.el || c.contains(press.el));
      const el = together ? sel : select(pressed(press));
      if (el) {
        const same = matches(selKey);
        const mates = together ? matesOf() : [];
        const still = map(same, (x) => x);
        each(group, (g) => add(still, g));
        drag = rec({ kind: "move", el, key: selKey, same, was: begin(selKey, same), x0: press.x, y0: press.y, t0: getT(el), rect0: el.getBoundingClientRect(), lines: snapLines(el, still), mates });
        document.documentElement.classList.toggle("hc-dragging", true);
      } else press = null;
    }
    if (!drag) return;
    e.preventDefault();
    // Where the pointer is now; the next frame moves the element there (applyDrag).
    drag.at = { x: e.clientX, y: e.clientY, free: e.metaKey || e.ctrlKey, centre: e.altKey, shift: e.shiftKey };
    redraw();
  }, true);
  onPerson(document, "pointerup", (e) => {
    if (!e.isTrusted) return;
    // However long after the Escape it comes, the click it ends selects nothing.
    if (calledOff) { calledOff = false; swallowNext(); return; }
    const f = framing;
    framing = null;
    if (f && f.box) {
      // What lies wholly inside the frame, the outermost of it, in the order of the page; with Shift, added to what
      // was selected.
      const b = f.box;
      const inside = filter(document.querySelectorAll("[data-hc-src]"), (el) => {
        if (overlay.contains(el)) return false;
        const r = el.getBoundingClientRect();
        return shown(el) && r.left >= b.x && r.top >= b.y && r.right <= b.x + b.w && r.bottom <= b.y + b.h;
      });
      const all = f.more && sel && sel.dataset.hcSrc ? chosen() : [];
      each(filter(inside, (el) => !some(inside, (o) => o !== el && o.contains(el))), (el) => {
        if (!some(all, (o) => o === el || o.contains(el) || el.contains(o))) add(all, el);
      });
      swallowNext();
      press = null;
      selectAll(all);
      redraw();
      return;
    }
    if (drawing) {
      const d = drawing;
      drawing = null;
      swallowNext();
      if (tool) addWith(tool, d.box ? d.box.x : e.clientX, d.box ? d.box.y : e.clientY, d.box && d.box.w >= 8 && d.box.h >= 8 ? d.box : null);
      redraw();
      return;
    }
    const p = press;
    press = null;
    if (drag) {
      // The last place the pointer reported is where the element is left.
      applyDrag();
      const d = drag;
      drag = null;
      guide = null;
      document.documentElement.classList.remove("hc-dragging");
      // The click that ends any drag does nothing. The handles stay on the page now, so the one that ends a
      // resize lands on a handle, which is no element: unswallowed, it would let the selection go.
      swallowNext();
      // Where it was put, as written: the page may have drawn it again meanwhile.
      const t = d.t || d.t0;
      const moved = t[0] !== d.t0[0] || t[1] !== d.t0[1];
      // Let go with Alt: a copy is left where it was let go and the original goes back (one element, not one the
      // page's script draws, nor a card of a list, where every card would get one). The admin copies it and, the
      // page loaded again, puts the copy there (`hc:place`). Otherwise it is moved, and the admin says why.
      const held = d.kind === "move" && moved && e.altKey;
      const alt = !held ? "" : d.key.includes(" ") ? "drawn" : d.mates && d.mates.length ? "many" : d.same.length > 1 ? "list" : "";
      if (held && !alt) {
        const r = d.el.getBoundingClientRect();
        const x = r.left + scrollX, y = r.top + scrollY;
        putBack(d);
        send({ type: "hc:dup", src: d.key, tag: d.el.localName, x, y, sx: scrollX, sy: scrollY });
      } else if (d.kind === "move" && moved) send({ type: "hc:move", src: d.key, x: t[0], y: t[1], from: d.t0, alt, also: map(d.mates || [], (m) => ({ src: m.key, tag: m.tag, x: (m.t || m.t0)[0], y: (m.t || m.t0)[1], from: m.t0 })) });
      if (d.kind === "size" && (d.w != null || d.h != null)) send({ type: "hc:resize", src: d.key, w: d.w ?? null, h: d.h ?? null, x: t[0], y: t[1], from: d.t0 });
      redraw();
      return;
    }
    if (!p || !p.el) return;
    if (performance.now() - p.t > HOLD) { swallowNext(); select(pressed(p)); }
  }, true);
  // A gesture the browser takes over (scrolling, a system gesture) ends ours without a save.
  onPerson(document, "pointercancel", (e) => { if (e.isTrusted) callOff(); }, true);
  // Back to exactly what it was when the gesture began; nothing is saved.
  function callOff() {
    if (drag) putBack(drag);
    press = null;
    framing = null;
    drag = null;
    drawing = null;
    guide = null;
    document.documentElement.classList.remove("hc-dragging");
    redraw();
  }
  // What was pressed, found again by its key when the page drew it again while it was held.
  const pressed = (p) => (p.el.isConnected || !p.key ? p.el : nth(matches(p.key), 0) || p.el);
  // The click that ends a long press or a drag does nothing; if none follows, the next real click still works.
  function swallowNext() {
    swallow = true;
    setTimeout(() => { swallow = false; }, 400);
  }
  on(document, "dragstart", (e) => { if (!picking && !inControl(e.target)) e.preventDefault(); }, true);

  // The pen: with a tool chosen (hc:tool), the next click says where to add. The admin adds it to the template
  // and reloads; then hc:place puts the new element exactly where the click was (in page coordinates).
  let tool = null;
  // What the tool adds goes into the flow of the page, not where it is put: after the block pointed at ("block"),
  // or after the part of the page that block is in ("page").
  let toolFlow = "";
  const setTool = (kind, flow) => {
    tool = kind || null;
    toolFlow = tool && (flow === "page" || flow === "block") ? flow : "";
    flowAt = null;
    drawing = null;
    document.documentElement.classList.toggle("hc-tool", !!tool);
    redraw();
  };
  // On a page of many records: the field of one record that the element at a point shows, if any. Its rich text
  // takes what is added there as that record's own (the server decides; anything else is passed over).
  const nearField = (at) => {
    const f = at && at.closest("[data-hc-field]");
    return f ? f.dataset.hcField || "" : "";
  };
  // Says where the tool's element goes: at a point of the view (and a size, when one was drawn), or after a block.
  function addWith(kind, x, y, box) {
    const at = elementAt(x, y);
    // On a record's own page what is added is that record's: it goes into the record's rich text.
    const own = document.querySelector('[data-hc-own="rich"]');
    const field = own ? own.dataset.hcField : "";
    const near = own ? "" : nearField(at);
    const block = toolFlow && !field ? blockOf(at, toolFlow === "page") : null;
    if (block) send({ type: "hc:add", kind, src: block.dataset.hcSrc, place: "after", field, near, sx: scrollX, sy: scrollY });
    // What the page's script draws, it draws again without what was added into it.
    else if (drawnAt(x, y)) send({ type: "hc:add", refused: "drawn" });
    else if (at) send({ type: "hc:add", kind, src: at.dataset.hcSrc, field, near, x: toolFlow ? null : x + scrollX, y: y + scrollY, w: box ? Math.round(box.w) : null, h: box ? Math.round(box.h) : null, sx: scrollX, sy: scrollY });
    setTool(null);
  }
  // Pictures still loading move everything below them when they arrive: what is placed is measured once those in
  // view or above it have (a picture further down moves nothing above it), and three seconds at most.
  // No promise: a page script can replace Promise's statics and its `then`, and so choose when, or with what, an await
  // goes on.
  const settled = (go) => {
    let left = 0, done = false;
    const end = () => { if (!done) { done = true; go(); } };
    const one = () => { if (--left <= 0) end(); };
    const images = document.images;
    for (let i = 0; i < images.length; i++) {
      const img = images[i];
      if (img.complete || img.getBoundingClientRect().top >= innerHeight) continue;
      left++;
      on(img, "load", one, { once: true });
      on(img, "error", one, { once: true });
    }
    if (!left) end();
    else setTimeout(end, 3000);
  };
  function placeAt(src, x, y, sx, sy, w, h) {
    const el = document.querySelector(`[data-hc-src="${CSS.escape(src)}"]`);
    // Without a point (a pasted picture) it stays where the page puts it.
    if (x == null) { if (el) { el.scrollIntoView({ block: "nearest" }); select(el); } return; }
    scrollTo(sx, sy);
    if (!el) return;
    // Out of sight while it waits, so it is never seen where it is about to leave.
    el.style.visibility = "hidden";
    // The admin asked for this (hc:place): what it says once the pictures are in is still the admin's.
    const mine = inside > 0;
    settled(() => {
      if (mine) inside++;
      try { placed(el, src, x, y, sx, sy, w, h); } finally { if (mine) inside--; }
    });
  }
  function placed(el, src, x, y, sx, sy, w, h) {
    el.style.visibility = "";
    scrollTo(sx, sy);
    // From where it is drawn now: a copy has the place of what it was copied from (a new element has none).
    const r = el.getBoundingClientRect(), t = getT(el);
    const dx = fix(t[0] + x - (r.left + scrollX), true), dy = fix(t[1] + y - (r.top + scrollY), true);
    setProp(src, "translate", `${dx}px ${dy}px`);
    // Drawn to a size: it is that size from the start.
    if (w && h) {
      setProp(src, "box-sizing", "border-box");
      setProp(src, "max-width", "none");
      setProp(src, "width", w + "px");
      // A text grows with what is written in it: only its width was drawn.
      const tall = !/^(p|h[1-6]|blockquote|ul|ol|a|span)$/.test(el.localName);
      if (tall) setProp(src, "height", h + "px");
      select(el);
      send({ type: "hc:resize", src, w, h: tall ? h : null, x: dx, y: dy, from: [0, 0] });
      return;
    }
    select(el);
    send({ type: "hc:move", src, x: dx, y: dy, from: [0, 0] });
  }
  // What is at a point of the view; on empty space, the element nearest it.
  function elementAt(x, y) {
    const dist = (el) => {
      const b = el.getBoundingClientRect();
      return Math.hypot(Math.max(b.left - x, 0, x - b.right), Math.max(b.top - y, 0, y - b.bottom));
    };
    const hits = document.elementsFromPoint(x, y);
    for (let i = 0; i < hits.length; i++) { const s = sourceOf(hits[i]); if (s) return s; }
    let near = null, far = Infinity;
    each(document.querySelectorAll("body [data-hc-src]"), (el) => {
      if (!el.getBoundingClientRect().width) return;
      const d = dist(el);
      if (d < far) { far = d; near = el; }
    });
    return near;
  }
  onPerson(document, "click", (e) => {
    if (!e.isTrusted) return;
    // With a tool, the press that ended just now has said where (pointerup): its click does nothing.
    if (tool) { e.preventDefault(); e.stopPropagation(); return; }
    if (picking) return;
    if (swallow) { swallow = false; e.preventDefault(); e.stopPropagation(); return; }
    if (editing && editing.contains(e.target)) return;
    const el = pickOf(e.target);
    if (!el && pressHidden) { pressHidden = false; send({ type: "hc:hidden" }); }
    if (!el) return deselect(true);
    // A quick click on a link, a button or a field does what it does, and the selection lets go, so typing
    // there never reaches the canvas.
    if (e.target.closest(INTERACTIVE)) return deselect(true);
    e.preventDefault();
    if (e.shiftKey && sel) return toggle(el);
    // A second click on a selected text writes in it, as a double click does.
    if (sel === el && !editing && (el.dataset.hcSrc || textOnly(el)) && !el.querySelector("img, svg, video, iframe, canvas") && ((el.textContent || "").trim() || PARAGRAPHS[el.localName] === true)) return startEdit(el);
    select(el);
  }, true);
  onPerson(document, "dblclick", (e) => {
    if (!e.isTrusted || picking) return;
    const el = pickOf(e.target);
    if (!el || inControl(e.target)) return;
    e.preventDefault();
    if (sel !== el) select(el);
    if (sel !== el) return;
    // A picture has nothing to write in: it opens to be cropped and adjusted (one a template writes).
    if (el.localName === "img") return el.dataset.hcSrc ? send({ type: "hc:open", what: "image", src: selKey }) : undefined;
    startEdit(el);
  }, true);
  onPerson(document, "contextmenu", (e) => {
    if (!e.isTrusted || picking) return;
    const el = pickOf(e.target);
    if (!el) return;
    e.preventDefault();
    select(el, { x: e.clientX, y: e.clientY });
  }, true);
  // A key the person pressed: in the page, or in the admin with no field there to take it (`hc:keydown`).
  let composedAt = 0;
  onPerson(document, "compositionend", () => { composedAt = Date.now(); }, true);
  const onKey = (e) => {
    if (!e.isTrusted) return;
    // A key that an input method is composing with (choosing a candidate, Enter or Escape to end it) is its own;
    // Safari sends the Enter that ends a composition just after it ends.
    if (e.isComposing || e.keyCode === 229 || (e.key === "Enter" && Date.now() - composedAt < 80)) return;
    // Escape with a drag or a resize under way calls it off, as the browser's pointercancel does.
    if (e.key === "Escape" && drag) { e.preventDefault(); callOff(); calledOff = true; return; }
    if (tool && e.key === "Escape") { e.preventDefault(); drawing = null; send({ type: "hc:key", key: "escape" }); redraw(); return; }
    if (editing) {
      if (e.key === "Escape") { e.preventDefault(); finishEdit(false); }
      else if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); finishEdit(true, true); }
      else if (e.key === "Tab") { e.preventDefault(); finishEdit(true); }
      return;
    }
    if (picking || inControl(e.target) || inShadow(e.target)) return;
    const mod = e.metaKey || e.ctrlKey;
    // Undo and redo walk every change made, with a selection or without one.
    if (mod && (e.key === "z" || e.key === "Z")) { e.preventDefault(); send({ type: "hc:key", key: e.shiftKey ? "redo" : "undo" }); return; }
    // 1, 2 and 3: the page at the desktop, tablet and phone widths.
    // A run of arrow presses is saved first, for the width it was made at.
    if (!mod && !e.altKey && (e.key === "1" || e.key === "2" || e.key === "3")) { e.preventDefault(); flushNudge(); send({ type: "hc:key", key: "tier", n: Number(e.key) - 1 }); return; }
    if (!sel) return;
    // Escape goes one level out, to what holds it; from the top, or with several selected, nothing is selected.
    if (e.key === "Escape") { const up = group.length ? null : parentOf(sel); if (up) select(up); else deselect(true); }
    // Cmd+A: everything beside it in what holds it that is shown, the one selected leading. One the page's script
    // draws stays selected alone.
    else if (mod && (e.key === "a" || e.key === "A")) {
      e.preventDefault();
      if (sel.dataset.hcSrc) {
        const all = [sel];
        if (sel.parentElement) each(sel.parentElement.children, (c) => { if (c !== sel && c.dataset.hcSrc && pickOf(c) === c && shown(c)) add(all, c); });
        selectAll(all);
      }
    }
    // Shift+Enter goes out to what holds it; Enter goes into a block, or writes in a text.
    else if (e.key === "Enter" && e.shiftKey) { e.preventDefault(); const up = parentOf(sel); if (up) select(up); }
    else if (e.key === "Enter" && sel.localName === "img") { e.preventDefault(); if (sel.dataset.hcSrc) send({ type: "hc:open", what: "image", src: selKey }); }
    else if (e.key === "Enter" && childOf(sel) && !some(sel.childNodes, (n) => n.nodeType === 3 && n.data.trim())) { e.preventDefault(); select(childOf(sel)); }
    else if (e.key === "Enter") { e.preventDefault(); startEdit(sel); }
    else if (e.key === "Tab") {
      // Tab goes on to the next element beside it, Shift+Tab back.
      const around = sel.parentElement ? filter(sel.parentElement.children, (c) => pickOf(c) === c) : [];
      const next = nth(around, indexOf(around, sel) + (e.shiftKey ? -1 : 1));
      if (next) { e.preventDefault(); select(next); next.scrollIntoView({ block: "nearest" }); }
    }
    else if (mod && (e.key === "]" || e.key === "[")) { e.preventDefault(); send({ type: "hc:key", key: e.key === "]" ? "forward" : "backward" }); }
    else if (mod && (e.key === "c" || e.key === "C") && !String(getSelection()).trim()) send({ type: "hc:key", key: "copy" });
    else if (e.key === "Delete" || e.key === "Backspace") { e.preventDefault(); send({ type: "hc:key", key: "delete" }); }
    else if (mod && (e.key === "d" || e.key === "D")) { e.preventDefault(); send({ type: "hc:key", key: "duplicate" }); }
    else if (e.key === "ArrowLeft" || e.key === "ArrowRight" || e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      const step = e.shiftKey ? 10 : 1;
      const dx = e.key === "ArrowLeft" ? -step : e.key === "ArrowRight" ? step : 0;
      const dy = e.key === "ArrowUp" ? -step : e.key === "ArrowDown" ? step : 0;
      if (!nudgeFrom) nudgeFrom = create(null);
      const from = nudgeFrom;
      const moves = map(chosen(), (el, i) => {
        const key = i ? el.dataset.hcSrc : selKey, t = getT(el);
        if (!(key in from)) from[key] = t;
        setProp(key, "translate", `${t[0] + dx}px ${t[1] + dy}px`);
        return { src: key, tag: el.localName, x: t[0] + dx, y: t[1] + dy, from: from[key] };
      });
      redraw();
      clearTimeout(nudged);
      // One save for a run of key presses, sent as the person's own when it goes out early too.
      const mine = inside > 0;
      nudgeSave = () => {
        clearTimeout(nudged);
        nudgeSave = null;
        nudgeFrom = null;
        if (mine) inside++;
        const m0 = moves[0];
        try { send({ type: "hc:move", src: m0.src, x: m0.x, y: m0.y, from: m0.from, also: filter(moves, (m, i) => i > 0) }); } finally { if (mine) inside--; }
      };
      nudged = setTimeout(flushNudge, 400);
    }
  };
  onPerson(document, "keydown", onKey, true);
  // An edit ends with the person's own key or pointer: Enter, Escape or Tab, a press elsewhere in the page, or one in
  // the admin (`hc:end`). Never by focus leaving it, which a page's script can make happen (`blur()`) as well.

  // ---- pictures dragged or pasted in: the admin uploads each and places it where it landed ----
  // Dropped on a picture, it takes that picture's place.
  const imageIn = (files) => find(files || [], (f) => /^image\//.test(f.type));
  const hasFiles = (e) => !!e.dataTransfer && includes(e.dataTransfer.types || [], "Files");
  function dropAt(file, x, y, point) {
    if (drawnAt(x, y)) return send({ type: "hc:drop", refused: "drawn" });
    const at = elementAt(x, y);
    if (!at) return;
    const own = document.querySelector('[data-hc-own="rich"]');
    const replace = at.localName === "img";
    send({ type: "hc:drop", file, src: at.dataset.hcSrc, tag: at.localName, replace, field: own ? own.dataset.hcField : "", near: own || replace ? "" : nearField(at), x: point ? x + scrollX : null, y: point ? y + scrollY : null, sx: scrollX, sy: scrollY });
  }
  onPerson(document, "dragover", (e) => {
    if (!e.isTrusted || !hasFiles(e)) return;
    // Never the browser's own drop, which would open the file in place of the page.
    e.preventDefault();
    if (picking) return;
    e.dataTransfer.dropEffect = "copy";
    const el = elementAt(e.clientX, e.clientY) || null;
    if (el !== dropOver) { dropOver = el; redraw(); }
  }, true);
  on(document, "dragleave", (e) => {
    if (!e.relatedTarget && dropOver) { dropOver = null; redraw(); }
  }, true);
  onPerson(document, "drop", (e) => {
    if (!e.isTrusted || !hasFiles(e)) return;
    e.preventDefault();
    dropOver = null;
    redraw();
    if (picking) return;
    const file = imageIn(e.dataTransfer.files);
    if (!file) return send({ type: "hc:drop", refused: true });
    dropAt(file, e.clientX, e.clientY, true);
  }, true);
  // Pasted, it goes into the selected element, else into what is in the middle of the view.
  onPerson(document, "paste", (e) => {
    if (!e.isTrusted || editing || picking || inControl(e.target)) return;
    const file = imageIn(e.clipboardData && e.clipboardData.files);
    // No picture: the element copied on this page a moment ago is pasted (the admin knows which).
    if (!file) return send({ type: "hc:key", key: "paste" });
    e.preventDefault();
    const b = sel ? sel.getBoundingClientRect() : null;
    dropAt(file, b ? b.left + Math.min(b.width / 2, 20) : innerWidth / 2, b ? b.top + Math.min(b.height / 2, 20) : innerHeight / 2, false);
  }, true);

  // ---- checks: hand-edited elements that run off the screen, cover other content, or have tiny text ----
  // Measured at this width only, as warnings; nothing is changed.
  const MIN_TEXT = 12;
  let lastWarn = "";
  function check() {
    const all = document.querySelectorAll("[data-hc-src]");
    const edited = filter(all, (el) => el.dataset.hc || touched[el.dataset.hcSrc] === true || /translate|width|height/.test(el.getAttribute("style") || ""));
    // A drawn element's look is kept in the sheet under its key: those the canvas changed in this load are checked too.
    for (const key in touched) if (key.includes(" ")) each(matches(key), (el) => { if (!includes(edited, el)) add(edited, el); });
    const width = document.documentElement.clientWidth;
    const content = filter(all, (el) => {
      const b = el.getBoundingClientRect();
      return b.width && b.height && !el.querySelector("[data-hc-src]");
    }, 600);
    const items = [];
    each(edited, (el) => {
      const b = el.getBoundingClientRect();
      if (!b.width || !b.height) return;
      const src = keyOf(el);
      if (!src) return;
      if (b.right > width + 1 || b.left < -1) add(items, { src, kind: "overflow" });
      const text = (el.innerText || "").trim();
      if (text && parseFloat(getComputedStyle(el).fontSize) < MIN_TEXT) add(items, { src, kind: "small" });
      const hit = find(content, (o) => {
        if (o === el || o.dataset.hcSrc === src || o.contains(el) || el.contains(o)) return false;
        const r = o.getBoundingClientRect();
        const w = Math.min(b.right, r.right) - Math.max(b.left, r.left);
        const h = Math.min(b.bottom, r.bottom) - Math.max(b.top, r.top);
        return w > 2 && h > 2 && w * h > 0.1 * Math.min(b.width * b.height, r.width * r.height);
      });
      if (hit) add(items, { src, kind: "overlap" });
    });
    const key = stringify(items);
    if (key !== lastWarn) { lastWarn = key; send({ type: "hc:warnings", items }); }
  }
  let checkTimer = 0;
  const checkSoon = () => { clearTimeout(checkTimer); checkTimer = setTimeout(check, 300); };

  // ---- messages from the admin, through its port ----
  fromAdmin = (m) => {
    if (m.type === "hc:activate") activate(m.n == null ? null : Number(m.n), true);
    else if (m.type === "hc:pick") setPicking(m.on);
    else if (m.type === "hc:back" && hist.i > 0) history.back();
    else if (m.type === "hc:forward" && hist.i < hist.stack.length - 1) history.forward();
    else if (m.type === "hc:style" && typeof m.src === "string" && typeof m.prop === "string") {
      const v = m.value ? String(m.value) : "";
      setProp(m.src, m.prop, v);
      // As the saved rule has it: a width or a height sizes the border box, and no max-width holds it back. The
      // number typed is the size drawn.
      if (m.prop === "width" || m.prop === "height") {
        const el = elOf(m.src);
        const sized = v !== "" || !!(el && el.style.getPropertyValue(m.prop === "width" ? "height" : "width"));
        setProp(m.src, "box-sizing", sized ? "border-box" : "");
        setProp(m.src, "max-width", sized ? "none" : "");
      }
      redraw();
    } else if (m.type === "hc:deselect") deselect(false);
    else if (m.type === "hc:align" && sel && group.length && typeof m.how === "string") alignAll(m.how);
    // A key pressed in the admin, where nothing took it (a press on the bar left the keyboard there): it acts here.
    else if (m.type === "hc:keydown" && typeof m.key === "string") {
      onKey(assign(create(null), { key: m.key, shiftKey: m.shift === true, altKey: m.alt === true, metaKey: m.meta === true, ctrlKey: m.ctrl === true,
        target: document.body, isTrusted: true, preventDefault: () => {}, stopPropagation: () => {} }));
    }
    // The person pressed somewhere in the admin: an edit in progress ends as a press elsewhere ends it.
    else if (m.type === "hc:end") { if (editing) finishEdit(true); }
    // Every drawn element of the selected one's kind, or that one alone: it is selected again under the other key.
    else if (m.type === "hc:scope") {
      if (sel && !sel.isConnected) refind();
      if (sel && sel.isConnected && selSubs) select(sel, null, !!m.one);
    }
    else if (m.type === "hc:shared") { sharedSel = !!m.on; redraw(); }
    else if (m.type === "hc:tool") setTool(typeof m.kind === "string" ? m.kind : null, m.flow);
    // The admin changed how the selected element looks: what it is now, for the panel that shows it.
    else if (m.type === "hc:measure") { if (sel) send({ type: "hc:measured", src: selKey, style: styleOf(sel), rect: rectOfSel() }); }
    else if (m.type === "hc:choose" && typeof m.src === "string") {
      const el = elOf(m.src);
      if (el) { el.scrollIntoView({ block: "nearest" }); select(el); }
    }
    else if (m.type === "hc:write" && typeof m.src === "string") {
      const el = elOf(m.src);
      if (el) { if (sel !== el) select(el); startEdit(el); }
    }
    else if (m.type === "hc:focus" && typeof m.src === "string") {
      const el = elOf(m.src);
      if (el) {
        // Vertically only: an element that runs off the side must not scroll the page sideways.
        const r = el.getBoundingClientRect();
        scrollTo({ top: scrollY + r.top - (innerHeight - r.height) / 2, behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
        later(() => select(el), 350);
      }
    }
    else if (m.type === "hc:edit" && typeof m.src === "string") {
      // The paragraph that begins after one ended with Enter: writing goes on in it.
      const el = elOf(m.src);
      if (el) { el.scrollIntoView({ block: "nearest" }); select(el); startEdit(el); }
    }
    else if (m.type === "hc:place" && typeof m.src === "string") placeAt(m.src, m.x == null ? null : Number(m.x) || 0, Number(m.y) || 0, Number(m.sx) || 0, Number(m.sy) || 0, Number(m.w) || 0, Number(m.h) || 0);
    else if (m.type === "hc:scroll-back") scrollBack();
    else if (m.type === "hc:mark-color" && typeof m.color === "string" && CSS.supports("color", m.color)) {
      document.documentElement.style.setProperty("--mark", m.color);
    }
    // The words of a drawn element were changed in a file and the page loaded again: does it show them now? Still
    // the old ones, and what changed was something else (a value the script looks for, data). Up to 3 s, for the
    // page to fetch and draw.
    else if (m.type === "hc:check" && typeof m.el === "string") {
      const squash = (t) => String(t || "").replace(/\s+/g, " ").trim();
      const want = squash(m.text), was = squash(m.was), t0 = performance.now();
      const look = () => {
        const shown = map(matches(m.el), (e) => squash(e.textContent));
        if (includes(shown, want)) return send({ type: "hc:checked", el: m.el, shows: "new" });
        if (performance.now() - t0 < 3000) return setTimeout(look, 150);
        send({ type: "hc:checked", el: m.el, shows: includes(shown, was) ? "old" : "" });
      };
      look();
    }
  };

  // In-page navigation (hash links, history.pushState by a site script followed by popstate).
  const moved = () => { hist.stack[hist.i] = path(); save(); send(where("hc:navigated")); redraw(); };
  on(window, "hashchange", moved);
  on(window, "popstate", moved);

  // The overlay is drawn over what the page lifts above everything else too (an open modal <dialog>, a popover):
  // it is lifted the same way, and lifted again over whatever the page opens after it.
  const lift = () => {
    if (!overlay.showPopover) return;
    try {
      overlay.popover = "manual";
      if (overlay.matches(":popover-open")) overlay.hidePopover();
      overlay.showPopover();
    } catch (e) { overlay.removeAttribute("popover"); }
  };
  const start = () => {
    document.documentElement.appendChild(overlay);
    lift();
    on(document, "toggle", (e) => { if (e.target !== overlay && e.newState === "open") lift(); }, true);
    on(window, "scroll", () => redraw(true), true);
    on(window, "resize", redraw);
    on(window, "scroll", noteScroll, { passive: true });
    // A class or a style the script changes moves things as much as what it adds or takes away does.
    if (document.body && Observer) apply(observe, new Observer((list) => {
      for (let i = 0; i < list.length; i++) if (list[i].attributeName === "open" && list[i].target.localName === "dialog" && list[i].target.open) { lift(); break; }
      // At once, not at the next frame: what is typed meanwhile would be lost.
      if (editing && !editing.isConnected) refind();
      redraw();
    }), [document.body, { __proto__: null, childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: seq(["class", "style", "open", "hidden"]) }]);
    if (Sizer) apply(sizeObserve, new Sizer(redraw), [document.documentElement]);
    draw();
    const changes = [];
    const note = (n) => { if (!includes(changes, n)) add(changes, n); };
    each(marks(), (el) => note(Number(el.dataset.hcChange)));
    each(pageChanges, note);
    if (!firstLoad) send(where("hc:navigated"));
    // On a record's own page what the pen adds goes into that record's text, which holds less than a page does.
    send(where("hc:ready", { changes: sorted(changes), rich: !!document.querySelector('[data-hc-own="rich"]') }));
  };
  if (document.readyState === "loading") on(document, "DOMContentLoaded", start);
  else start();
})();
