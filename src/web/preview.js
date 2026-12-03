// cms-harness preview: draws change markers over the page and talks to the admin that frames it.
//
// The page is served under the admin's preview entry, /_hc/preview/<token>/… on the admin's own address, in a
// sandbox without allow-same-origin, so its own origin is opaque ("null"). It never reaches the admin's DOM: the
// only channel is postMessage with window.parent. Outgoing messages are addressed to the address it was served
// from (the admin's); incoming ones are accepted only from window.parent and from that origin.
// The server keeps the page's own absolute paths under the preview (attributes, CSS, the import map); this script
// does the same for fetch() and XMLHttpRequest, and reports paths without the prefix.
//
// admin -> preview: {type:"hc:activate", n} {type:"hc:pick", on} {type:"hc:back"} {type:"hc:forward"} {type:"hc:mark-color", color}
//                   {type:"hc:style", src, prop, value} {type:"hc:deselect"} {type:"hc:edit", src} {type:"hc:scroll-back"}
// preview -> admin: {type:"hc:ready", path, changes, canBack, canForward} {type:"hc:picked", items:[{path, selector, text, change}]}
//                   {type:"hc:navigated", path, canBack, canForward}
//                   {type:"hc:select", src, tag, text, rect, style, menu, own} {type:"hc:rect", rect} {type:"hc:deselect"} {type:"hc:text", src, text, was, field, next}
//                   {type:"hc:drop", file, src, tag, replace, field, x, y, sx, sy} (a picture dropped or pasted in)
//                   {type:"hc:add", kind, src, place, x, y, w, h, sx, sy} (the pen: a click, or a box drawn to size)
//                   {type:"hc:open", what:"image", src} (a picture was double-clicked)
// admin -> preview: {type:"hc:tool", kind, flow} {type:"hc:choose", src} {type:"hc:place", src, x, y, w, h, sx, sy}
// The canvas (selecting, editing text) only reports: the admin page checks and saves every edit.

// In the sandbox (no allow-same-origin) reading localStorage, sessionStorage or document.cookie throws, and a page
// that touches them at start stops dead: a blank preview. The page gets in-memory ones instead, so it runs as it
// would for a visitor; nothing is kept after the page is left. Runs before the page's own scripts.
(() => {
  const memory = () => {
    const m = new Map();
    return {
      getItem: (k) => (m.has(String(k)) ? m.get(String(k)) : null),
      setItem: (k, v) => { m.set(String(k), String(v)); },
      removeItem: (k) => { m.delete(String(k)); },
      clear: () => { m.clear(); },
      key: (i) => [...m.keys()][i] ?? null,
      get length() { return m.size; },
    };
  };
  for (const name of ["localStorage", "sessionStorage"]) {
    try { window[name].getItem("hc"); } catch (e) {
      try { Object.defineProperty(window, name, { value: memory(), configurable: true }); } catch (_) { /* left as it is */ }
    }
  }
  try { void document.cookie; } catch (e) {
    const jar = new Map();
    try {
      Object.defineProperty(document, "cookie", {
        configurable: true,
        get: () => [...jar].map(([k, v]) => `${k}=${v}`).join("; "),
        set: (text) => {
          const pair = String(text).split(";")[0], at = pair.indexOf("=");
          const k = (at < 0 ? pair : pair.slice(0, at)).trim(), v = at < 0 ? "" : pair.slice(at + 1).trim();
          if (/max-age=0|expires=thu, 01 jan 1970/i.test(text)) jar.delete(k); else if (k) jar.set(k, v);
        },
      });
    } catch (_) { /* left as it is */ }
  }
})();

(() => {
  "use strict";
  const ORIGIN = new URL(location.href).origin;
  const framed = window.parent !== window;
  const script = document.currentScript;
  const pageChanges = ((script && script.dataset.hcPage) || "").split(",").filter(Boolean).map(Number);
  const BASE = (script && script.dataset.hcBase) || "";

  const send = (msg) => { if (framed) window.parent.postMessage(msg, ORIGIN); };

  // A project that routes itself reads its own address: it must see the one it will have when live, not the
  // preview's. The server made the page's relative addresses absolute, and requests are kept in the preview below.
  const LIVE = !!(script && script.dataset.hcLive != null && BASE && location.pathname.startsWith(BASE));
  if (LIVE) {
    try { history.replaceState(history.state, "", (location.pathname.slice(BASE.length) || "/") + location.search + location.hash); } catch (e) { /* it stays under the preview */ }
  }

  // An absolute site path, moved under the preview; server routes and other hosts stay.
  // The page's own sign-in (/api/v1/members/…) goes to the preview too, which lets the admin in as a stand-in; so
  // does what a page asks the site's own API (its content, its search, its assistant), answered there as the
  // site would answer whom the preview is seen as. The rest of the API takes a key, which no page holds.
  const SITE_PATH = /^\/(?![\/\\]|(?:admin|api\/v1(?!\/(?:members|content|search|assistant)(?:[\/?#]|$))|uploads|_hc|mcp)(?:[\/?#]|$))/;
  // Once the frame's address is the live one, a request written relative to the page would leave the preview.
  const fromPage = (u) => {
    if (!LIVE || typeof u !== "string" || /^([a-z][a-z0-9+.-]*:|[\/#?])/i.test(u) || !u) return u;
    try { const abs = new URL(u, location.href); return abs.pathname + abs.search; } catch (e) { return u; }
  };
  const inPreview = (v) => { const u = fromPage(v); return typeof u === "string" && BASE && SITE_PATH.test(u) ? BASE + u : u; };
  const realFetch = window.fetch;

  // What the page asks of a back end as it runs is told to the environment, which keeps it for the system's checks:
  // a back end grown for this front end is then held against what the front end really asks, not only against
  // what its code reads like. Told in small batches, to the preview's own address; never read back here.
  const asked = [];
  let telling = 0;
  const tell = (by, method, url) => {
    try {
      const abs = new URL(String(url), location.href);
      // The page's own host (the preview's, or the live one a socket is opened on) is the site: only the path counts.
      const here = abs.host === location.host;
      let at = here ? abs.pathname + abs.search : abs.protocol.replace(/^ws/, "http") + "//" + abs.host + abs.pathname + abs.search;
      if (here && BASE && at.startsWith(BASE)) at = at.slice(BASE.length) || "/";
      if (here && at.startsWith("/_hc/")) return;
      asked.push({ by, method: String(method || "GET").toUpperCase(), url: at, page: path().split(/[?#]/)[0] });
      if (!telling) telling = setTimeout(flush, 250);
    } catch (e) { /* an address that cannot be read is not told */ }
  };
  const flush = () => {
    telling = 0;
    const batch = asked.splice(0, 50);
    if (!batch.length || !BASE || !realFetch) return;
    realFetch.call(window, BASE + "/_hc/asked", { method: "POST", headers: { "Content-Type": "text/plain" }, body: JSON.stringify(batch), keepalive: true }).catch(() => {});
    if (asked.length) telling = setTimeout(flush, 250);
  };
  window.addEventListener("pagehide", flush);

  if (realFetch) window.fetch = function (input, init) {
    const url = input && typeof input === "object" && "url" in input ? input.url : input;
    tell("fetch", (init && init.method) || (input && input.method), fromPage(url));
    return realFetch.call(window, inPreview(input), init);
  };
  const realOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (method, url, ...rest) { tell("client", method, fromPage(url)); return realOpen.call(this, method, inPreview(url), ...rest); };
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
  for (const [name, by] of [["WebSocket", "socket"], ["EventSource", "stream"]]) {
    const Real = window[name];
    if (!Real) continue;
    const Told = function (url, ...rest) { tell(by, "GET", url); return new Real(liveInPreview(url), ...rest); };
    Told.prototype = Real.prototype;
    for (const k of ["CONNECTING", "OPEN", "CLOSING", "CLOSED"]) if (k in Real) Told[k] = Real[k];
    try { window[name] = Told; } catch (e) { /* left as it is */ }
  }
  if (navigator.sendBeacon) {
    const realBeacon = navigator.sendBeacon.bind(navigator);
    // A beacon to the site goes to the preview's site, as a fetch does: sent as written it would land on the admin's own address.
    try { navigator.sendBeacon = (url, data) => { tell("client", "POST", fromPage(url)); return realBeacon(inPreview(typeof url === "string" ? url : String(url)), data); }; } catch (e) { /* left as it is */ }
  }
  document.addEventListener("submit", (e) => {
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
  let hist = { stack: [], i: -1 };
  try { if (window.name.startsWith(KEY)) hist = JSON.parse(window.name.slice(KEY.length)); } catch (e) { /* start over */ }
  const navType = (performance.getEntriesByType("navigation")[0] || {}).type;
  const here = path();
  const firstLoad = hist.i < 0;
  if (navType === "back_forward" && hist.stack[hist.i - 1] === here) hist.i -= 1;
  else if (navType === "back_forward" && hist.stack[hist.i + 1] === here) hist.i += 1;
  else if (navType === "reload" && hist.stack[hist.i] === here) { /* same entry */ }
  else { hist.stack = hist.stack.slice(0, hist.i + 1); hist.stack.push(here); hist.i = hist.stack.length - 1; }
  // Where the page shown before this one was scrolled to (noted below, a moment after each scroll). The note is
  // taken out of what is kept: a page that is never scrolled is at its top.
  const leftAt = hist.at;
  delete hist.at;
  const save = () => { try { window.name = KEY + JSON.stringify(hist); } catch (e) { /* ignore */ } };
  save();
  const where = () => ({ path: path(), canBack: hist.i > 0, canForward: hist.i < hist.stack.length - 1 });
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
      window.addEventListener("load", () => { if (Math.abs(scrollY - got) <= 1) go(); }, { once: true });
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

  const marks = () => Array.from(document.querySelectorAll("[data-hc-change]"));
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
    while (pool.length < n) pool.push(make(cls));
    while (pool.length > n) pool.pop().remove();
  };
  const rings = new Map(); // a marked element -> its ring and its dot (two elements can carry one change number)
  const hoverBox = make("hc-hover");
  const overBox = make("hc-over"); // what a click would select: the element under the pointer
  const drawBox = make("hc-draw"); // the box being drawn with a tool
  const insertLine = make("hc-insert"); // where a block added to the flow of the page would go
  const sames = []; // boxes for the other elements from the selected one's template line
  const selBox = make("hc-sel");
  const SPOTS = [[0, 0], [.5, 0], [1, 0], [0, .5], [1, .5], [0, 1], [.5, 1], [1, 1]];
  const handles = SPOTS.map(([x, y]) => {
    const h = make("hc-handle");
    h.dataset.dir = (y === 0 ? "n" : y === 1 ? "s" : "") + (x === 0 ? "w" : x === 1 ? "e" : "");
    return h;
  });
  const sizeTag = make("hc-size");
  const guideX = make("hc-guide v"), guideY = make("hc-guide h");
  const pickedBoxes = [];
  let drawn = false; // something is outlined now

  const draw = () => {
    const list = marks();
    const hov = picking && hovered ? hovered : dropOver;
    const on = sel && sel.isConnected ? sel : null;
    // A page that moves by itself (an animation, a ticker) brings us here every frame: with nothing to outline
    // and nothing outlined, that is all that happens.
    const over = !picking && !tool && !drag && !editing && under && under.isConnected && under !== on ? under : null;
    const into = tool && toolFlow && flowAt && flowAt.isConnected ? flowAt : null;
    if (!list.length && !drawn && !hov && !on && !guides.length && !picked.length && !over && !into && !drawing) return;

    // Everything is measured first and written after: a write between two measurements makes the browser lay
    // the page out again for the second.
    const markRects = list.map(rectOf);
    const hovRect = hov && hov.getBoundingClientRect();
    const overRect = over && over.getBoundingClientRect();
    const intoRect = into && into.getBoundingClientRect();
    // While it is dragged, the selected element's template line is the list found when the drag began.
    const others = on ? (drag && drag.el === on ? drag.same : Array.from(sameAs(on))).filter((el) => el !== on) : [];
    const otherRects = others.map((el) => el.getBoundingClientRect());
    const b = on && on.getBoundingClientRect();
    const pickedRects = picked.map((el) => el.getBoundingClientRect());

    const live = new Set();
    list.forEach((el, i) => {
      const box = markRects[i];
      if (!box.width && !box.height) return;
      live.add(el);
      let m = rings.get(el);
      if (!m) rings.set(el, (m = { ring: make("hc-box"), tip: make("hc-dot") }));
      const n = Number(el.dataset.hcChange);
      const active = n === selected || n === pointed;
      m.ring.classList.toggle("active", active);
      put(m.ring, box.left - 2, box.top - 2, box.width + 4, box.height + 4);
      const cls = active ? "hc-pin" : "hc-dot", text = active ? String(n) : "";
      if (m.tip.className !== cls) m.tip.className = cls;
      if (m.tip.textContent !== text) m.tip.textContent = text;
      put(m.tip, box.left - 2, box.top - 2);
    });
    for (const [el, m] of rings) {
      if (live.has(el)) continue;
      m.ring.remove();
      m.tip.remove();
      rings.delete(el);
    }

    if (hov) put(hoverBox, hovRect.left, hovRect.top, hovRect.width, hovRect.height);
    else hoverBox.hidden = true;
    if (over) put(overBox, overRect.left, overRect.top, overRect.width, overRect.height);
    else overBox.hidden = true;
    if (into) { put(insertLine, intoRect.left, intoRect.bottom + 2, intoRect.width, 4); put(overBox, intoRect.left, intoRect.top, intoRect.width, intoRect.height); }
    else insertLine.hidden = true;
    if (drawing && drawing.box) put(drawBox, drawing.box.x, drawing.box.y, drawing.box.w, drawing.box.h);
    else drawBox.hidden = true;

    fit(sames, others.length, "hc-same");
    otherRects.forEach((r, i) => put(sames[i], r.left, r.top, r.width, r.height));

    // A text being edited keeps its box and loses the handles and the size.
    const grips = !!on && !editing;
    if (on) {
      selBox.classList.toggle("shared", sharedSel);
      overlay.classList.toggle("hc-shared", sharedSel);
      put(selBox, b.left - 3, b.top - 3, b.width + 6, b.height + 6);
    } else selBox.hidden = true;
    handles.forEach((h, i) => {
      if (grips) put(h, b.left - 3 + (b.width + 6) * SPOTS[i][0], b.top - 3 + (b.height + 6) * SPOTS[i][1]);
      else h.hidden = true;
    });
    if (grips) {
      const text = Math.round(b.width) + " × " + Math.round(b.height);
      if (sizeTag.textContent !== text) sizeTag.textContent = text;
      put(sizeTag, b.left + b.width / 2, b.bottom + 12);
    } else sizeTag.hidden = true;

    const gx = guides.find((g) => g.x != null), gy = guides.find((g) => g.y != null);
    if (gx) put(guideX, gx.x, 0);
    else guideX.hidden = true;
    if (gy) put(guideY, 0, gy.y);
    else guideY.hidden = true;

    fit(pickedBoxes, picked.length, "hc-picked");
    pickedRects.forEach((r, i) => put(pickedBoxes[i], r.left, r.top, r.width, r.height));

    drawn = live.size > 0 || !!hov || !!on || guides.length > 0 || picked.length > 0 || !!over || !!into || !!drawing;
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
    const first = marks().find((el) => Number(el.dataset.hcChange) === n);
    if (scroll && first) (first.firstElementChild || first.parentElement || first).scrollIntoView({ block: "center", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
  };

  // ---- picking elements for the chat ----
  const selectorOf = (el) => {
    const parts = [];
    for (let e = el; e && e.nodeType === 1 && e !== document.documentElement; e = e.parentElement) {
      if (e.id) { parts.unshift("#" + CSS.escape(e.id)); break; }
      let part = e.localName;
      const same = e.parentElement ? Array.from(e.parentElement.children).filter((c) => c.localName === e.localName) : [];
      if (same.length > 1) part += ":nth-of-type(" + (same.indexOf(e) + 1) + ")";
      parts.unshift(part);
    }
    return parts.join(" > ");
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

  document.addEventListener("mouseover", (e) => {
    const target = e.target instanceof Element ? e.target : null;
    if (picking) { hovered = target; redraw(); return; }
    const at = sourceOf(target);
    if (tool && toolFlow) { const b = blockOf(at, toolFlow === "page"); if (b !== flowAt) { flowAt = b; redraw(); } }
    if (at !== under) { under = at; redraw(); }
    const mark = target && target.closest("[data-hc-change]");
    const n = mark ? Number(mark.dataset.hcChange) : null;
    if (n !== pointed) { pointed = n; redraw(); }
  }, true);
  document.addEventListener("click", (e) => {
    if (!picking || !(e.target instanceof Element)) return;
    // While picking, a click selects: links do not navigate and forms do not submit.
    e.preventDefault();
    e.stopPropagation();
    const el = e.target;
    picked = e.shiftKey ? (picked.includes(el) ? picked.filter((p) => p !== el) : picked.concat(el)) : [el];
    redraw();
    send({ type: "hc:picked", items: picked.map(itemOf) });
  }, true);
  document.addEventListener("mouseleave", () => { if (under || flowAt) { under = null; flowAt = null; redraw(); } });
  document.addEventListener("submit", (e) => { if (picking) e.preventDefault(); }, true);
  document.addEventListener("keydown", (e) => { if (picking && e.key === "Escape") setPicking(false); }, true);

  // ---- the canvas: select an element, edit its text, see style edits at once ----
  // A quick press (released within HOLD ms, moved less than MOVE px) is a plain click: links and buttons work.
  // Anything longer, a right-click, or a click on something that does nothing selects instead.
  const HOLD = 200, MOVE = 4;
  let sel = null; // the selected element
  let under = null; // the element under the pointer, which a click would select
  let flowAt = null; // the block a tool that adds to the flow of the page would add after
  let drawing = null; // a box being drawn with a tool: {x0, y0, box}
  let sharedSel = false; // it is in a template other pages use too (the admin says so)
  let editing = null; // the element whose text is being edited, and its text before
  let before = "";
  let press = null;
  let nudged = 0, nudgeFrom = null;
  let swallow = false; // the click that ends a long press selects, it does not navigate
  const INTERACTIVE = "a[href], area[href], button, input, select, textarea, label, summary, video, audio, [contenteditable], [onclick], [role=button]";
  // Controls the visitor works with: pressing, dragging or typing in them never edits the page.
  const CONTROLS = "input, textarea, select, option, video, audio, [contenteditable], [draggable=true]";
  const inControl = (t) => t instanceof Element && !!t.closest(CONTROLS) && !(editing && editing.contains(t));
  const sourceOf = (t) => {
    if (!(t instanceof Element)) return null;
    const svg = t.closest("svg");
    return (svg || t).closest("[data-hc-src]");
  };
  const STYLE = ["color", "backgroundColor", "fontSize", "fontWeight", "fontStyle", "textDecorationLine", "textAlign", "lineHeight", "borderRadius", "boxShadow", "fontFamily",
    "letterSpacing", "opacity", "borderTopWidth", "borderTopColor", "borderTopStyle", "paddingTop", "paddingRight", "paddingBottom", "paddingLeft", "marginTop", "marginBottom",
    "rowGap", "rotate", "translate", "overflowX", "backgroundImage", "objectFit", "objectPosition", "aspectRatio", "filter", "zIndex", "display"];
  // What people call an element, for the path from it up to the page: its tag, and a few of its words.
  const nameOf = (el) => ({ src: el.dataset.hcSrc, tag: el.localName, text: el.children.length ? "" : (el.textContent || "").trim().replace(/\s+/g, " ").slice(0, 24) });
  // The elements around one, nearest first: each can be selected in its place (a block covered by what is in it).
  const parentOf = (el) => { const p = el.parentElement && el.parentElement.closest("[data-hc-src]"); return p && p !== document.body ? p : null; };
  const pathOf = (el) => { const out = []; for (let p = parentOf(el); p && out.length < 8; p = parentOf(p)) out.push(nameOf(p)); return out; };
  const childOf = (el) => el.querySelector("[data-hc-src]");
  // The block an element is part of, where the page's flow goes on after it: the one whose parent holds blocks.
  const HOLDERS = new Set(["body", "main", "section", "article", "header", "footer", "aside", "div", "form"]);
  // `page`: the outermost one, a part of the page itself (a new section goes between the page's sections, not into
  // a card that was pointed at).
  const blockOf = (el, page) => {
    let at = null;
    for (let e = el; e && e !== document.body; e = e.parentElement) {
      if (!e.dataset || !e.dataset.hcSrc) continue;
      if (page && e.localName === "main" && at) break;
      at = e;
      if (!page && e.parentElement && HOLDERS.has(e.parentElement.localName) && getComputedStyle(e).display !== "inline") break;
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
    const key = [b.left, b.top, b.width, b.height].map(Math.round).join(",");
    if (key !== lastRect) { lastRect = key; send({ type: "hc:rect", rect: { x: b.left, y: b.top, w: b.width, h: b.height } }); }
  }
  const styleOf = (el) => { const cs = getComputedStyle(el), style = {}; for (const k of STYLE) style[k] = cs[k]; return style; };
  function select(el, menu) {
    if (!el || !el.dataset || !el.dataset.hcSrc) return;
    if (editing && editing !== el) finishEdit(true);
    if (sel !== el) sharedSel = false;
    sel = el;
    lastRect = "";
    const style = styleOf(el);
    // On a record's own page (the server marks that record's texts there) an edit is of this one record first.
    const own = !!document.querySelector("[data-hc-own]");
    const img = el.localName === "img" ? { w: el.naturalWidth, h: el.naturalHeight, src: el.getAttribute("src") || "" } : null;
    send({ type: "hc:select", src: el.dataset.hcSrc, tag: el.localName, text: (el.innerText || "").trim().slice(0, 200), rect: rectOfSel(), style, menu: menu || null, own,
      path: pathOf(el), child: !!childOf(el), img, same: sameAs(el).length, view: { w: innerWidth, h: innerHeight } });
    redraw();
  }
  function deselect(tell) {
    if (editing) finishEdit(true);
    if (!sel) return;
    sel = null;
    redraw();
    if (tell) send({ type: "hc:deselect" });
  }
  // The text as written, line breaks as "\n": not innerText, which applies text-transform (an uppercase style
  // would be saved as capitals).
  const plainText = (el) => Array.from(el.childNodes).map((n) => (n.nodeName === "BR" ? "\n" : n.nodeType === 3 ? n.data : n.textContent)).join("");
  const setPlain = (el, text) => {
    el.textContent = "";
    text.split("\n").forEach((line, i) => {
      if (i) el.appendChild(document.createElement("br"));
      el.appendChild(document.createTextNode(line));
    });
  };
  // What may sit inside a text that is still edited in place: words made bold, slanted, linked and the like. The
  // words change; what wraps them stays, and nothing new can be made inside (no Enter, no pasted markup).
  const INLINE = new Set(["a", "b", "strong", "i", "em", "u", "s", "small", "mark", "code", "span", "sup", "sub", "abbr", "time", "q", "cite", "kbd"]);
  const textNodes = (el) => { const out = []; const w = document.createTreeWalker(el, NodeFilter.SHOW_TEXT); while (w.nextNode()) out.push(w.currentNode); return out; };
  let mixed = false; // the element being edited holds inline elements: its text is sent piece by piece
  let piecesBefore = [];
  let wasEmpty = false; // it showed a record's field that had nothing in it yet (the server marks those)
  // The record and field an element shows and nothing else (the server says so): a text typed there is that field.
  const fieldOf = (el) => el.dataset.hcField || "";
  // An element of a record's rich text: what a person writes, paragraph after paragraph.
  const inBody = (el) => (el.dataset.hcSrc || "").startsWith("_hc/r/");
  // Paragraphs, headings and items a page writes: Enter there begins the next paragraph too.
  const PARAGRAPHS = new Set(["p", "li", "h1", "h2", "h3", "h4", "h5", "h6", "blockquote"]);
  // Ended with Enter there, a text is followed by the next paragraph: the admin adds it and says which to go on in.
  const goesOn = (el, enter) => !!enter && (inBody(el) || !!fieldOf(el) || PARAGRAPHS.has(el.localName));
  // A paragraph begun and left with nothing in it is taken out again.
  const dropsEmpty = (el) => inBody(el) || el.localName === "p" || el.localName === "li";
  function startEdit(el) {
    const kids = Array.from(el.querySelectorAll("*"));
    mixed = kids.some((c) => c.localName !== "br");
    if (mixed && !kids.every((c) => INLINE.has(c.localName) && !c.querySelector("br"))) return;
    editing = el;
    // The file's own line wraps and indentation are in the text too. Where the page draws them as one space they
    // are made one space before the edit begins, and none at the ends: else each would be saved as a line break
    // someone typed.
    if (!mixed && ["normal", "nowrap"].includes(getComputedStyle(el).whiteSpace)) {
      for (const n of Array.from(el.childNodes)) {
        if (n.nodeType !== 3) continue;
        let text = n.data.replace(/[ \t\n\r\f]+/g, " ");
        if (!n.previousSibling || n.previousSibling.nodeName === "BR") text = text.replace(/^ /, "");
        if (!n.nextSibling || n.nextSibling.nodeName === "BR") text = text.replace(/ $/, "");
        if (text !== n.data) n.data = text;
      }
    }
    before = plainText(el);
    piecesBefore = textNodes(el).map((n) => n.data);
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
      const now = textNodes(el).map((n) => n.data);
      const same = now.length === piecesBefore.length && now.every((t, i) => t === piecesBefore[i]);
      // Something but the words changed (a piece emptied away, markup made): put it back as it was.
      if (!keep || same || now.length !== piecesBefore.length) { if (!same) textNodes(el).forEach((n, i) => (n.data = piecesBefore[i] ?? "")); if (keep && !same) send({ type: "hc:text", src: el.dataset.hcSrc, refused: true }); }
      else send({ type: "hc:text", src: el.dataset.hcSrc, pieces: now, text: plainText(el), was: before, field: fieldOf(el), next: goesOn(el, enter) });
      redraw();
      return;
    }
    const text = plainText(el).replace(/\n$/, "");
    // A paragraph of a record's text begun and left with nothing in it is taken out again.
    if (dropsEmpty(el) && !fieldOf(el) && !text.trim() && !before.trim()) send({ type: "hc:text", src: el.dataset.hcSrc, text: "", was: "", field: "" });
    else if (!keep || text === before) {
      if (!keep) setPlain(el, before);
      // Nothing changed, but Enter still goes on to the next paragraph.
      else if (goesOn(el, enter) && !fieldOf(el)) send({ type: "hc:text", src: el.dataset.hcSrc, text, was: before, field: "", next: true });
    }
    else send({ type: "hc:text", src: el.dataset.hcSrc, text, was: before, field: fieldOf(el), next: goesOn(el, enter) });
    redraw();
  }
  // Inside a mixed text, only words go in: pasted markup becomes its text, and Enter ends the edit.
  document.addEventListener("paste", (e) => {
    if (!editing || !mixed) return;
    e.preventDefault();
    document.execCommand("insertText", false, (e.clipboardData?.getData("text/plain") || "").replace(/\s*\n\s*/g, " "));
  }, true);
  document.addEventListener("beforeinput", (e) => {
    if (editing && mixed && /^format|^insertParagraph|^insertLineBreak/.test(e.inputType)) e.preventDefault();
  }, true);
  // Dragging moves an element (translate), a handle resizes it (width/height). Both apply at once to every
  // element from the same template line; the admin saves them for the width being looked at.
  let drag = null; // {kind: "move"|"size", el, same, was, at, x0, y0, t0, w0, h0, dir, rect0, lines}
  let guides = [];
  const sameAs = (el) => document.querySelectorAll(`[data-hc-src="${CSS.escape(el.dataset.hcSrc)}"]`);
  const getT = (el) => {
    const t = (el.style.translate || getComputedStyle(el).translate || "none").split(" ").map(parseFloat);
    return [t[0] || 0, t[1] || 0];
  };
  const setAll = (els, prop, v) => { for (const e of els) e.style.setProperty(prop, v, "important"); };
  const setProp = (el, prop, v) => setAll(sameAs(el), prop, v);
  // What a drag writes into an element's own style, and what stood there before it began (value and priority):
  // a gesture that is called off puts exactly that back, and takes off what was not there.
  const DRAGGED = ["translate", "width", "height", "max-width", "box-sizing"];
  const inlineOf = (els) => els.map((e) => DRAGGED.map((p) => [e.style.getPropertyValue(p), e.style.getPropertyPriority(p)]));
  const restore = (els, was) => els.forEach((e, i) => DRAGGED.forEach((p, k) => {
    if (was[i][k][0]) e.style.setProperty(p, was[i][k][0], was[i][k][1]);
    else e.style.removeProperty(p);
  }));
  // The pointer may report several times between two frames: only where it is when the frame is drawn is
  // written, once, to the elements found when the drag began (redraw runs this before it draws).
  function applyDrag() {
    const d = drag;
    if (!d || !d.at) return;
    const { x, y, alt } = d.at;
    d.at = null;
    let dx = x - d.x0, dy = y - d.y0;
    if (d.kind === "move") {
      const r = d.rect0;
      // Alt turns snapping off.
      const sx = alt ? null : nearest([r.left + dx, r.left + r.width / 2 + dx, r.right + dx], d.lines.xs);
      const sy = alt ? null : nearest([r.top + dy, r.top + r.height / 2 + dy, r.bottom + dy], d.lines.ys);
      if (sx) dx += sx.d;
      if (sy) dy += sy.d;
      guides = [sx && { x: sx.at }, sy && { y: sy.at }].filter(Boolean);
      setAll(d.same, "translate", `${Math.round(d.t0[0] + dx)}px ${Math.round(d.t0[1] + dy)}px`);
    } else {
      const dir = d.dir;
      const w = dir.includes("e") ? d.w0 + dx : dir.includes("w") ? d.w0 - dx : null;
      const h = dir.includes("s") ? d.h0 + dy : dir.includes("n") ? d.h0 - dy : null;
      // Said once for the whole drag: these two do not change from frame to frame.
      if (!d.began) {
        d.began = true;
        setAll(d.same, "box-sizing", "border-box");
        if (w != null) setAll(d.same, "max-width", "none");
      }
      if (w != null) { d.w = Math.max(8, Math.round(w)); setAll(d.same, "width", d.w + "px"); }
      if (h != null) { d.h = Math.max(8, Math.round(h)); setAll(d.same, "height", d.h + "px"); }
      // Pulling a left or top handle keeps the opposite edge where it was.
      const tx = d.t0[0] + (dir.includes("w") && d.w ? d.w0 - d.w : 0);
      const ty = d.t0[1] + (dir.includes("n") && d.h ? d.h0 - d.h : 0);
      if (tx !== d.t0[0] || ty !== d.t0[1]) setAll(d.same, "translate", `${Math.round(tx)}px ${Math.round(ty)}px`);
    }
  }
  const SNAP = 6;
  function snapLines(el) {
    const xs = [], ys = [];
    let n = 0;
    for (const o of document.querySelectorAll("[data-hc-src]")) {
      if (n > 400) break;
      if (o.dataset.hcSrc === el.dataset.hcSrc || el.contains(o)) continue;
      const b = o.getBoundingClientRect();
      if (!b.width || !b.height || b.bottom < 0 || b.top > innerHeight) continue;
      n++;
      xs.push(b.left, b.left + b.width / 2, b.right);
      ys.push(b.top, b.top + b.height / 2, b.bottom);
    }
    return { xs, ys };
  }
  const nearest = (edges, lines) => {
    let best = null;
    for (const e of edges) for (const l of lines) {
      const d = l - e;
      if (Math.abs(d) <= SNAP && (!best || Math.abs(d) < Math.abs(best.d))) best = { d, at: l };
    }
    return best;
  };
  document.addEventListener("pointerdown", (e) => {
    // A press on the page: what the admin has open over it (a menu) closes, as it would for a press beside it.
    if (e.button === 0) send({ type: "hc:down" });
    if (tool && e.button === 0 && !picking) {
      // With a tool, a press begins a box: let go at once and the element is added there at its own size,
      // drag and it is added at the size drawn.
      e.preventDefault();
      drawing = { x0: e.clientX, y0: e.clientY, box: null };
      return;
    }
    if (picking || tool || e.button !== 0 || editing && editing.contains(e.target)) return;
    const handle = e.target instanceof Element && e.target.closest(".hc-handle");
    if (handle && sel) {
      e.preventDefault();
      const b = sel.getBoundingClientRect();
      const same = Array.from(sameAs(sel));
      drag = { kind: "size", el: sel, same, was: inlineOf(same), dir: handle.dataset.dir, x0: e.clientX, y0: e.clientY, t0: getT(sel), w0: b.width, h0: b.height };
      return;
    }
    if (inControl(e.target)) return;
    press = { x: e.clientX, y: e.clientY, t: performance.now(), el: sourceOf(e.target), target: e.target };
  }, true);
  document.addEventListener("pointermove", (e) => {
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
    if (press && !drag && press.el && Math.hypot(e.clientX - press.x, e.clientY - press.y) > MOVE) {
      const el = press.el;
      select(el);
      const same = Array.from(sameAs(el));
      drag = { kind: "move", el, same, was: inlineOf(same), x0: press.x, y0: press.y, t0: getT(el), rect0: el.getBoundingClientRect(), lines: snapLines(el) };
      document.documentElement.classList.add("hc-dragging");
    }
    if (!drag) return;
    e.preventDefault();
    // Where the pointer is now; the next frame moves the element there (applyDrag).
    drag.at = { x: e.clientX, y: e.clientY, alt: e.altKey };
    redraw();
  }, true);
  document.addEventListener("pointerup", (e) => {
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
      guides = [];
      document.documentElement.classList.remove("hc-dragging");
      // The click that ends any drag does nothing. The handles stay on the page now, so the one that ends a
      // resize lands on a handle, which is no element: unswallowed, it would let the selection go.
      swallowNext();
      const t = getT(d.el);
      const moved = t[0] !== d.t0[0] || t[1] !== d.t0[1];
      if (d.kind === "move" && moved) send({ type: "hc:move", src: d.el.dataset.hcSrc, x: t[0], y: t[1], from: d.t0 });
      if (d.kind === "size" && (d.w != null || d.h != null)) send({ type: "hc:resize", src: d.el.dataset.hcSrc, w: d.w ?? null, h: d.h ?? null, x: t[0], y: t[1], from: d.t0 });
      redraw();
      return;
    }
    if (!p || !p.el) return;
    if (performance.now() - p.t > HOLD) { swallowNext(); select(p.el); }
  }, true);
  // A gesture the browser takes over (scrolling, a system gesture) ends ours without a save.
  document.addEventListener("pointercancel", () => {
    // Back to exactly what it was when the gesture began.
    if (drag) restore(drag.same, drag.was);
    press = null;
    drag = null;
    drawing = null;
    guides = [];
    document.documentElement.classList.remove("hc-dragging");
    redraw();
  }, true);
  // The click that ends a long press or a drag does nothing; if none follows, the next real click still works.
  function swallowNext() {
    swallow = true;
    setTimeout(() => { swallow = false; }, 400);
  }
  document.addEventListener("dragstart", (e) => { if (!picking && !inControl(e.target)) e.preventDefault(); }, true);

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
  // Says where the tool's element goes: at a point of the view (and a size, when one was drawn), or after a block.
  function addWith(kind, x, y, box) {
    const at = elementAt(x, y);
    // On a record's own page what is added is that record's: it goes into the record's rich text.
    const own = document.querySelector('[data-hc-own="rich"]');
    const field = own ? own.dataset.hcField : "";
    const block = toolFlow && !field ? blockOf(at, toolFlow === "page") : null;
    if (block) send({ type: "hc:add", kind, src: block.dataset.hcSrc, place: "after", field, sx: scrollX, sy: scrollY });
    else if (at) send({ type: "hc:add", kind, src: at.dataset.hcSrc, field, x: toolFlow ? null : x + scrollX, y: y + scrollY, w: box ? Math.round(box.w) : null, h: box ? Math.round(box.h) : null, sx: scrollX, sy: scrollY });
    setTool(null);
  }
  // Pictures still loading move everything below them when they arrive: what is placed is measured once those in
  // view or above it have (a picture further down moves nothing above it), and three seconds at most.
  const settled = () => Promise.race([
    Promise.all([...document.images].filter((i) => !i.complete && i.getBoundingClientRect().top < innerHeight).map((i) => new Promise((done) => {
      i.addEventListener("load", done, { once: true });
      i.addEventListener("error", done, { once: true });
    }))),
    new Promise((done) => setTimeout(done, 3000)),
  ]);
  async function placeAt(src, x, y, sx, sy, w, h) {
    const el = document.querySelector(`[data-hc-src="${CSS.escape(src)}"]`);
    // Without a point (a pasted picture) it stays where the page puts it.
    if (x == null) { if (el) { el.scrollIntoView({ block: "nearest" }); select(el); } return; }
    scrollTo(sx, sy);
    if (!el) return;
    // Out of sight while it waits, so it is never seen where it is about to leave.
    el.style.visibility = "hidden";
    await settled();
    el.style.visibility = "";
    scrollTo(sx, sy);
    const r = el.getBoundingClientRect();
    const dx = Math.round(x - (r.left + scrollX)), dy = Math.round(y - (r.top + scrollY));
    setProp(el, "translate", `${dx}px ${dy}px`);
    // Drawn to a size: it is that size from the start.
    if (w && h) {
      setProp(el, "box-sizing", "border-box");
      setProp(el, "max-width", "none");
      setProp(el, "width", w + "px");
      // A text grows with what is written in it: only its width was drawn.
      const tall = !/^(p|h[1-6]|blockquote|ul|ol|a|span)$/.test(el.localName);
      if (tall) setProp(el, "height", h + "px");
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
    const near = () => [...document.querySelectorAll("body [data-hc-src]")].filter((el) => el.getBoundingClientRect().width).sort((a, b) => dist(a) - dist(b))[0];
    return document.elementsFromPoint(x, y).map(sourceOf).find(Boolean) || near();
  }
  document.addEventListener("click", (e) => {
    // With a tool, the press that ended just now has said where (pointerup): its click does nothing.
    if (tool) { e.preventDefault(); e.stopPropagation(); return; }
    if (picking) return;
    if (swallow) { swallow = false; e.preventDefault(); e.stopPropagation(); return; }
    if (editing && editing.contains(e.target)) return;
    const el = sourceOf(e.target);
    if (!el) return deselect(true);
    // A quick click on a link, a button or a field does what it does, and the selection lets go, so typing
    // there never reaches the canvas.
    if (e.target.closest(INTERACTIVE)) return deselect(true);
    e.preventDefault();
    // A second click on a selected text writes in it, as a double click does.
    if (sel === el && !editing && !el.querySelector("img, svg, video, iframe, canvas") && ((el.textContent || "").trim() || PARAGRAPHS.has(el.localName))) return startEdit(el);
    select(el);
  }, true);
  document.addEventListener("dblclick", (e) => {
    if (picking) return;
    const el = sourceOf(e.target);
    if (!el || inControl(e.target)) return;
    e.preventDefault();
    if (sel !== el) select(el);
    // A picture has nothing to write in: it opens to be cropped and adjusted.
    if (el.localName === "img") return send({ type: "hc:open", what: "image", src: el.dataset.hcSrc });
    startEdit(el);
  }, true);
  document.addEventListener("contextmenu", (e) => {
    if (picking) return;
    const el = sourceOf(e.target);
    if (!el) return;
    e.preventDefault();
    select(el, { x: e.clientX, y: e.clientY });
  }, true);
  document.addEventListener("keydown", (e) => {
    if (tool && e.key === "Escape") { e.preventDefault(); drawing = null; send({ type: "hc:key", key: "escape" }); redraw(); return; }
    if (editing) {
      if (e.key === "Escape") { e.preventDefault(); finishEdit(false); }
      else if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); finishEdit(true, true); }
      return;
    }
    if (picking || !sel || inControl(e.target)) return;
    const mod = e.metaKey || e.ctrlKey;
    if (e.key === "Escape") deselect(true);
    // Shift+Enter goes out to what holds it; Enter goes into a block, or writes in a text.
    else if (e.key === "Enter" && e.shiftKey) { e.preventDefault(); const up = parentOf(sel); if (up) select(up); }
    else if (e.key === "Enter" && sel.localName === "img") { e.preventDefault(); send({ type: "hc:open", what: "image", src: sel.dataset.hcSrc }); }
    else if (e.key === "Enter" && childOf(sel) && !Array.from(sel.childNodes).some((n) => n.nodeType === 3 && n.data.trim())) { e.preventDefault(); select(childOf(sel)); }
    else if (e.key === "Enter") { e.preventDefault(); startEdit(sel); }
    else if (e.key === "Tab") {
      // Tab goes on to the next element beside it, Shift+Tab back.
      const around = sel.parentElement ? Array.from(sel.parentElement.children).filter((c) => c.dataset && c.dataset.hcSrc) : [];
      const next = around[around.indexOf(sel) + (e.shiftKey ? -1 : 1)];
      if (next) { e.preventDefault(); select(next); next.scrollIntoView({ block: "nearest" }); }
    }
    else if (mod && (e.key === "]" || e.key === "[")) { e.preventDefault(); send({ type: "hc:key", key: e.key === "]" ? "forward" : "backward" }); }
    else if (mod && e.key.toLowerCase() === "c" && !String(getSelection()).trim()) send({ type: "hc:key", key: "copy" });
    else if (e.key === "Delete" || e.key === "Backspace") { e.preventDefault(); send({ type: "hc:key", key: "delete" }); }
    else if (mod && e.key.toLowerCase() === "z") { e.preventDefault(); send({ type: "hc:key", key: e.shiftKey ? "redo" : "undo" }); }
    else if (mod && e.key.toLowerCase() === "d") { e.preventDefault(); send({ type: "hc:key", key: "duplicate" }); }
    else if (e.key.startsWith("Arrow")) {
      e.preventDefault();
      const step = e.shiftKey ? 10 : 1;
      const [x, y] = getT(sel);
      const nx = x + (e.key === "ArrowLeft" ? -step : e.key === "ArrowRight" ? step : 0);
      const ny = y + (e.key === "ArrowUp" ? -step : e.key === "ArrowDown" ? step : 0);
      setProp(sel, "translate", `${nx}px ${ny}px`);
      redraw();
      clearTimeout(nudged);
      const el = sel, from = nudgeFrom || [x, y];
      nudgeFrom = from;
      // One save for a run of key presses.
      nudged = setTimeout(() => { nudgeFrom = null; send({ type: "hc:move", src: el.dataset.hcSrc, x: nx, y: ny, from }); }, 400);
    }
  }, true);
  document.addEventListener("focusout", (e) => { if (editing && e.target === editing) finishEdit(true); }, true);

  // ---- pictures dragged or pasted in: the admin uploads each and places it where it landed ----
  // Dropped on a picture, it takes that picture's place.
  const imageIn = (files) => Array.from(files || []).find((f) => /^image\//.test(f.type));
  const hasFiles = (e) => !!e.dataTransfer && Array.from(e.dataTransfer.types || []).includes("Files");
  function dropAt(file, x, y, point) {
    const at = elementAt(x, y);
    if (!at) return;
    const own = document.querySelector('[data-hc-own="rich"]');
    const replace = at.localName === "img";
    send({ type: "hc:drop", file, src: at.dataset.hcSrc, tag: at.localName, replace, field: own ? own.dataset.hcField : "", x: point ? x + scrollX : null, y: point ? y + scrollY : null, sx: scrollX, sy: scrollY });
  }
  document.addEventListener("dragover", (e) => {
    if (!hasFiles(e)) return;
    // Never the browser's own drop, which would open the file in place of the page.
    e.preventDefault();
    if (picking) return;
    e.dataTransfer.dropEffect = "copy";
    const el = elementAt(e.clientX, e.clientY) || null;
    if (el !== dropOver) { dropOver = el; redraw(); }
  }, true);
  document.addEventListener("dragleave", (e) => {
    if (!e.relatedTarget && dropOver) { dropOver = null; redraw(); }
  }, true);
  document.addEventListener("drop", (e) => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    dropOver = null;
    redraw();
    if (picking) return;
    const file = imageIn(e.dataTransfer.files);
    if (!file) return send({ type: "hc:drop", refused: true });
    dropAt(file, e.clientX, e.clientY, true);
  }, true);
  // Pasted, it goes into the selected element, else into what is in the middle of the view.
  document.addEventListener("paste", (e) => {
    if (editing || picking || inControl(e.target)) return;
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
    const edited = [...document.querySelectorAll("[data-hc-src]")].filter((el) => el.dataset.hc || /translate|width|height/.test(el.getAttribute("style") || ""));
    const width = document.documentElement.clientWidth;
    const content = [...document.querySelectorAll("[data-hc-src]")].filter((el) => {
      const b = el.getBoundingClientRect();
      return b.width && b.height && !el.querySelector("[data-hc-src]");
    }).slice(0, 600);
    const items = [];
    for (const el of edited) {
      const b = el.getBoundingClientRect();
      if (!b.width || !b.height) continue;
      const src = el.dataset.hcSrc;
      if (b.right > width + 1 || b.left < -1) items.push({ src, kind: "overflow" });
      const text = (el.innerText || "").trim();
      if (text && parseFloat(getComputedStyle(el).fontSize) < MIN_TEXT) items.push({ src, kind: "small" });
      const hit = content.find((o) => {
        if (o === el || o.dataset.hcSrc === src || o.contains(el) || el.contains(o)) return false;
        const r = o.getBoundingClientRect();
        const w = Math.min(b.right, r.right) - Math.max(b.left, r.left);
        const h = Math.min(b.bottom, r.bottom) - Math.max(b.top, r.top);
        return w > 2 && h > 2 && w * h > 0.1 * Math.min(b.width * b.height, r.width * r.height);
      });
      if (hit) items.push({ src, kind: "overlap" });
    }
    const key = JSON.stringify(items);
    if (key !== lastWarn) { lastWarn = key; send({ type: "hc:warnings", items }); }
  }
  let checkTimer = 0;
  const checkSoon = () => { clearTimeout(checkTimer); checkTimer = setTimeout(check, 300); };

  // ---- messages from the admin ----
  window.addEventListener("message", (e) => {
    if (e.source !== window.parent || e.origin !== ORIGIN || !e.data || typeof e.data !== "object") return;
    const m = e.data;
    if (m.type === "hc:activate") activate(m.n == null ? null : Number(m.n), true);
    else if (m.type === "hc:pick") setPicking(m.on);
    else if (m.type === "hc:back" && hist.i > 0) history.back();
    else if (m.type === "hc:forward" && hist.i < hist.stack.length - 1) history.forward();
    else if (m.type === "hc:style" && typeof m.src === "string" && typeof m.prop === "string") {
      for (const el of document.querySelectorAll(`[data-hc-src="${CSS.escape(m.src)}"]`)) {
        if (m.value) el.style.setProperty(m.prop, String(m.value), "important");
        else el.style.removeProperty(m.prop);
      }
      redraw();
    } else if (m.type === "hc:deselect") deselect(false);
    else if (m.type === "hc:shared") { sharedSel = !!m.on; redraw(); }
    else if (m.type === "hc:tool") setTool(typeof m.kind === "string" ? m.kind : null, m.flow);
    // The admin changed how the selected element looks: what it is now, for the panel that shows it.
    else if (m.type === "hc:measure") { if (sel) send({ type: "hc:measured", src: sel.dataset.hcSrc, style: styleOf(sel), rect: rectOfSel() }); }
    else if (m.type === "hc:choose" && typeof m.src === "string") {
      const el = document.querySelector(`[data-hc-src="${CSS.escape(m.src)}"]`);
      if (el) { el.scrollIntoView({ block: "nearest" }); select(el); }
    }
    else if (m.type === "hc:write" && typeof m.src === "string") {
      const el = document.querySelector(`[data-hc-src="${CSS.escape(m.src)}"]`);
      if (el) { select(el); startEdit(el); }
    }
    else if (m.type === "hc:focus" && typeof m.src === "string") {
      const el = document.querySelector(`[data-hc-src="${CSS.escape(m.src)}"]`);
      if (el) {
        // Vertically only: an element that runs off the side must not scroll the page sideways.
        const r = el.getBoundingClientRect();
        scrollTo({ top: scrollY + r.top - (innerHeight - r.height) / 2, behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
        setTimeout(() => select(el), 350);
      }
    }
    else if (m.type === "hc:edit" && typeof m.src === "string") {
      // The paragraph that begins after one ended with Enter: writing goes on in it.
      const el = document.querySelector(`[data-hc-src="${CSS.escape(m.src)}"]`);
      if (el) { el.scrollIntoView({ block: "nearest" }); select(el); startEdit(el); }
    }
    else if (m.type === "hc:place" && typeof m.src === "string") placeAt(m.src, m.x == null ? null : Number(m.x) || 0, Number(m.y) || 0, Number(m.sx) || 0, Number(m.sy) || 0, Number(m.w) || 0, Number(m.h) || 0);
    else if (m.type === "hc:scroll-back") scrollBack();
    else if (m.type === "hc:mark-color" && typeof m.color === "string" && CSS.supports("color", m.color)) {
      document.documentElement.style.setProperty("--mark", m.color);
    }
  });

  // In-page navigation (hash links, history.pushState by a site script followed by popstate).
  const moved = () => { hist.stack[hist.i] = path(); save(); send(Object.assign({ type: "hc:navigated" }, where())); redraw(); };
  window.addEventListener("hashchange", moved);
  window.addEventListener("popstate", moved);

  const start = () => {
    document.documentElement.appendChild(overlay);
    window.addEventListener("scroll", () => redraw(true), true);
    window.addEventListener("resize", redraw);
    window.addEventListener("scroll", noteScroll, { passive: true });
    if (document.body) new MutationObserver(redraw).observe(document.body, { childList: true, subtree: true, characterData: true });
    if (window.ResizeObserver) new ResizeObserver(redraw).observe(document.documentElement);
    draw();
    const changes = Array.from(new Set(marks().map((el) => Number(el.dataset.hcChange)).concat(pageChanges))).sort((a, b) => a - b);
    if (!firstLoad) send(Object.assign({ type: "hc:navigated" }, where()));
    // On a record's own page what the pen adds goes into that record's text, which holds less than a page does.
    send(Object.assign({ type: "hc:ready", changes, rich: !!document.querySelector('[data-hc-own="rich"]') }, where()));
  };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
})();
