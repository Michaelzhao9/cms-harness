/* Kelpwick Notes — one script for every page; body[data-page] says which page this is. */
(function () {
  'use strict';

  var KEY_STORE = 'kelpwick.apiKey';
  var $ = function (sel) { return document.querySelector(sel); };
  var params = new URLSearchParams(location.search);

  function esc(s) {
    return String(s).replace(/[&<>"']/g, function (c) { return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]; });
  }
  function day(iso) {
    return new Date(iso).toLocaleDateString('en-GB', { day: 'numeric', month: 'short', year: 'numeric' });
  }

  // fetch wrapper: resolves { status, headers, data } for any answer, rejects only when the network fails
  function api(path, opts) {
    opts = opts || {};
    var headers = Object.assign({ Accept: 'application/json' }, opts.headers || {});
    if (opts.json !== undefined) headers['Content-Type'] = 'application/json';
    if (opts.key) headers['X-Api-Key'] = opts.key;
    return fetch(path, { method: opts.method || 'GET', headers: headers, body: opts.json !== undefined ? JSON.stringify(opts.json) : undefined })
      .then(function (res) {
        var ct = res.headers.get('Content-Type') || '';
        var body = res.status === 204 || res.status === 304 || ct.indexOf('json') < 0 ? Promise.resolve(null) : res.json();
        return body.then(function (data) { return { status: res.status, headers: res.headers, data: data }; });
      });
  }

  // The handbook's light Markdown: ## headings, - lists, **bold**, `code`, [text](/notes/slug)
  function render(md) {
    var html = [], list = false;
    md.split('\n').forEach(function (line) {
      var inline = esc(line)
        .replace(/\*\*(.+?)\*\*/g, '<strong>$1</strong>')
        .replace(/`([^`]+)`/g, '<code>$1</code>')
        .replace(/\[([^\]]+)\]\(((?:\/|https?:\/\/)[^)\s]*)\)/g, '<a href="$2">$1</a>');
      var m;
      if ((m = /^\s*-\s+(.*)$/.exec(line))) { if (!list) { html.push('<ul>'); list = true; } html.push('<li>' + inline.replace(/^\s*-\s+/, '') + '</li>'); return; }
      if (list) { html.push('</ul>'); list = false; }
      if ((m = /^##\s+/.exec(line))) html.push('<h2>' + inline.replace(/^##\s+/, '') + '</h2>');
      else if (line.trim()) html.push('<p>' + inline + '</p>');
    });
    if (list) html.push('</ul>');
    return html.join('\n');
  }

  // Server-sent events: open pages hear about every change.
  function live(onEvent) {
    if (!window.EventSource) return;
    var es = new EventSource('/api/events'), dot = $('#live-status');
    es.onopen = function () { if (dot) dot.textContent = '● Live'; };
    es.onerror = function () { if (dot) dot.textContent = 'Reconnecting…'; };
    ['note.created', 'note.updated', 'note.deleted'].forEach(function (type) {
      es.addEventListener(type, function (e) { onEvent(type, JSON.parse(e.data)); });
    });
  }

  function tagLinks(tags, current) {
    return tags.map(function (t) {
      var name = typeof t === 'string' ? t : t.name;
      return '<li><a href="/?tag=' + encodeURIComponent(name) + '"' + (name === current ? ' class="on"' : '') + '>' + esc(name) +
        (typeof t === 'string' ? '' : ' (' + t.notes + ')') + '</a></li>';
    }).join('');
  }

  // ---------------------------------------------------------------- the list of notes
  function indexPage() {
    var tag = params.get('tag'), next = null;
    if (tag) { $('#list-title').textContent = 'Tagged: ' + tag; $('#list-intro').innerHTML = '<a href="/">Show all notes</a>'; }
    if (params.get('deleted')) { $('#live').hidden = false; $('#live').textContent = 'The note was deleted.'; }
    api('/api/tags').then(function (r) { if (r.status === 200) $('#tags').innerHTML = tagLinks(r.data, tag); });

    function item(n, fresh) {
      return '<li' + (fresh ? ' class="fresh"' : '') + '><a class="title" href="/notes/' + esc(n.slug) + '">' + esc(n.title) + '</a>' +
        '<p>' + esc(n.excerpt) + '</p><p class="meta">Revision ' + n.rev + ' · ' + day(n.updated_at) + ' · ' + n.tags.map(esc).join(', ') + '</p></li>';
    }
    function load(append, freshSlug) {
      var q = new URLSearchParams();
      if (tag) q.set('tag', tag);
      if (append && next) q.set('after', next);
      return api('/api/notes' + (q.toString() ? '?' + q : '')).then(function (r) {
        if (r.status !== 200) { $('#note-list').innerHTML = '<li class="status error">Could not load notes (' + r.status + ').</li>'; return; }
        var html = r.data.notes.map(function (n) { return item(n, n.slug === freshSlug); }).join('');
        if (!append && !html) html = '<li class="muted">No notes here yet.</li>';
        if (append) $('#note-list').insertAdjacentHTML('beforeend', html); else $('#note-list').innerHTML = html;
        next = r.data.next;
        $('#more').hidden = !next;
      });
    }
    $('#more').addEventListener('click', function () { load(true); });
    load(false);
    live(function (type, d) {
      $('#live').hidden = false;
      $('#live').textContent = type === 'note.deleted' ? 'A note was just deleted.' : (type === 'note.created' ? 'New note: ' : 'Just changed: ') + d.title;
      load(false, d.slug);
    });
  }

  // ---------------------------------------------------------------- one note, at /notes/<slug>
  function notePage() {
    var slug = location.pathname.split('/').pop(), etag = null;
    function show(n) {
      document.title = n.title + ' — Kelpwick Notes';
      $('#note-title').textContent = n.title;
      $('#note-meta').textContent = 'Revision ' + n.rev + ' · saved by ' + n.author + ' on ' + day(n.updated_at);
      $('#note-tags').innerHTML = tagLinks(n.tags);
      $('#note-body').innerHTML = render(n.body);
      $('#edit-link').href = '/edit?slug=' + encodeURIComponent(n.slug);
      $('#note-actions').hidden = false;
    }
    function fetchNote() {
      return api('/api/notes/' + encodeURIComponent(slug), { headers: etag ? { 'If-None-Match': etag } : {} }).then(function (r) {
        if (r.status === 304) return null;
        if (r.status === 200) { etag = r.headers.get('ETag'); show(r.data); return r.data; }
        $('#note-actions').hidden = true;
        $('#note-title').textContent = r.status === 410 ? 'This note was deleted' : r.status === 404 ? 'No such note' : 'Could not load this note';
        $('#note-body').innerHTML = '<p><a href="/search?q=' + encodeURIComponent(slug.replace(/-/g, ' ')) + '">Search the handbook</a> or go <a href="/">back to all notes</a>.</p>';
        return null;
      });
    }
    fetchNote();
    $('#show-history').addEventListener('click', function () {
      api('/api/notes/' + encodeURIComponent(slug) + '/revisions').then(function (r) {
        if (r.status !== 200) return;
        $('#history').innerHTML = '<li>Revision ' + r.data.current + ' (this one)</li>' + r.data.revisions.map(function (v) {
          return '<li>Revision ' + v.rev + ' · ' + esc(v.author) + ' · ' + day(v.created_at) + '</li>';
        }).join('');
        $('#history').hidden = false;
      });
    });
    live(function (type, d) {
      if (d.slug !== slug) return;
      var banner = $('#live-banner');
      if (type === 'note.deleted') { banner.hidden = false; banner.textContent = 'This note was just deleted.'; return; }
      fetchNote().then(function (n) {
        if (!n) return;
        banner.hidden = false;
        banner.textContent = 'This note was just changed by ' + n.author + '. You are now reading revision ' + n.rev + '.';
      });
    });
  }

  // ---------------------------------------------------------------- new note / edit note
  function editPage() {
    var slug = params.get('slug'), etag = null, status = $('#form-status');
    function say(text, kind) { status.className = 'status ' + (kind || ''); status.textContent = text; }
    function key() { return localStorage.getItem(KEY_STORE) || ''; }
    function showKey() {
      $('#key-summary').textContent = key() ? 'Your API key: ' + key().slice(0, 8) + '…' : 'Your API key (needed to save)';
      $('#key-box').open = !key();
    }
    showKey();
    $('#key-form').addEventListener('submit', function (e) {
      e.preventDefault();
      var v = $('#api-key').value.trim();
      if (v) localStorage.setItem(KEY_STORE, v);
      $('#api-key').value = '';
      showKey();
    });
    $('#forget-key').addEventListener('click', function () { localStorage.removeItem(KEY_STORE); showKey(); });

    if (slug) {
      $('#edit-title').textContent = 'Edit note';
      $('#slug-row').hidden = true;
      $('#cancel').href = '/notes/' + encodeURIComponent(slug);
      api('/api/notes/' + encodeURIComponent(slug)).then(function (r) {
        if (r.status !== 200) { say(r.data ? r.data.message : 'Could not load the note.', 'error'); $('#save').disabled = true; return; }
        etag = r.headers.get('ETag');
        $('#edit-title').textContent = 'Edit: ' + r.data.title;
        $('#title').value = r.data.title;
        $('#tags').value = r.data.tags.join(', ');
        $('#body').value = r.data.body;
        $('#delete').hidden = false;
      });
    }

    function refused(r) {
      if (r.status === 401) return say('Your API key was not accepted. Check it, or ask the harbour office for a new one.', 'error');
      if (r.status === 403) return say('This API key can only read. Ask the harbour office for an editing key.', 'error');
      if (r.status === 412) {
        return say('Someone saved a newer version of this note (' + (r.data && /revision \d+/.exec(r.data.message) || ['a newer revision'])[0] +
          ') while you were editing. Your text is still here: copy it, reload the page to see theirs, and merge the two.', 'error');
      }
      say(r.data ? r.data.message : 'Saving failed (' + r.status + ').', 'error');
    }

    $('#note-form').addEventListener('submit', function (e) {
      e.preventDefault();
      if (!key()) { $('#key-box').open = true; return say('Enter your API key first.', 'error'); }
      var note = { title: $('#title').value, body: $('#body').value, tags: $('#tags').value.split(',').map(function (t) { return t.trim(); }).filter(Boolean) };
      say('Saving…');
      if (slug) {
        api('/api/notes/' + encodeURIComponent(slug), { method: 'PUT', key: key(), json: note, headers: { 'If-Match': etag } }).then(function (r) {
          if (r.status !== 200) return refused(r);
          etag = r.headers.get('ETag');
          say('Saved revision ' + r.data.rev + '.', 'ok');
        });
      } else {
        if ($('#slug').value.trim()) note.slug = $('#slug').value.trim();
        api('/api/notes', { method: 'POST', key: key(), json: note }).then(function (r) {
          if (r.status === 201) { location.href = '/notes/' + r.data.slug; return; }
          if (r.status === 409) return say('A note with that address already exists. Choose another slug.', 'error');
          refused(r);
        });
      }
    });

    var armed = false;
    $('#delete').addEventListener('click', function () {
      if (!armed) { armed = true; $('#delete').textContent = 'Really delete?'; return; }
      api('/api/notes/' + encodeURIComponent(slug), { method: 'DELETE', key: key(), headers: { 'If-Match': etag } }).then(function (r) {
        if (r.status === 204) location.href = '/?deleted=' + encodeURIComponent(slug);
        else refused(r);
      });
    });
  }

  // ---------------------------------------------------------------- search
  function searchPage() {
    var q = (params.get('q') || '').trim();
    $('#q').value = q;
    if (!q) return;
    document.title = q + ' — Search — Kelpwick Notes';
    api('/api/search?q=' + encodeURIComponent(q)).then(function (r) {
      if (r.status !== 200) { $('#result-count').textContent = r.data ? r.data.message : 'Search failed.'; return; }
      var n = r.data.total;
      $('#result-count').textContent = n ? n + (n === 1 ? ' note matches ' : ' notes match ') + q : 'No notes match ' + q + '.';
      $('#results').innerHTML = r.data.results.map(function (x) {
        // the snippet is HTML from the API: escaped text with <mark> around the matches
        return '<li><a class="title" href="/notes/' + esc(x.slug) + '">' + esc(x.title) + '</a><p>' + x.snippet + '</p></li>';
      }).join('');
    });
  }

  var pages = { index: indexPage, note: notePage, edit: editPage, search: searchPage };
  var page = pages[document.body.getAttribute('data-page')];
  if (page) page();
})();
