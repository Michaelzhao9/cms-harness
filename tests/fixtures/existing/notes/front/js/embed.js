/* Kelpwick Notes widget for other sites (the club website loads it from notes.kelpwick.example).
   <div data-kelpwick-notes data-limit="5"></div>
   <script src="https://notes.kelpwick.example/js/embed.js" async></script>
   It calls the notes API on its own origin, across origins (CORS), and keeps the list current with
   server-sent events. */
(function () {
  'use strict';
  var me = document.currentScript;
  var base = me ? new URL(me.src).origin : 'https://notes.kelpwick.example';
  var esc = function (s) { return String(s).replace(/[&<>"]/g, function (c) { return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]; }); };

  function fill(box) {
    var limit = Math.min(20, Number(box.getAttribute('data-limit')) || 5);
    return fetch(base + '/api/notes?limit=' + limit, { headers: { Accept: 'application/json' } })
      .then(function (res) { if (!res.ok) throw new Error(res.status); return res.json(); })
      .then(function (data) {
        box.innerHTML = '<ul class="kelpwick-notes">' + data.notes.map(function (n) {
          return '<li><a href="' + base + '/notes/' + esc(n.slug) + '">' + esc(n.title) + '</a></li>';
        }).join('') + '</ul><p class="kelpwick-notes-more"><a href="' + base + '/">All crew notes</a></p>';
      })
      .catch(function () { box.innerHTML = '<p><a href="' + base + '/">Crew notes</a></p>'; });
  }

  function start() {
    var boxes = [].slice.call(document.querySelectorAll('[data-kelpwick-notes]'));
    if (!boxes.length) return;
    boxes.forEach(fill);
    if (window.EventSource) {
      var es = new EventSource(base + '/api/events');
      ['note.created', 'note.updated', 'note.deleted'].forEach(function (t) { es.addEventListener(t, function () { boxes.forEach(fill); }); });
    }
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start); else start();
})();
