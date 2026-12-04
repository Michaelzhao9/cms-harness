/* Willowbank Family Clinic — small enhancements, loaded on every page. */
(function () {
  'use strict';

  // From the Django docs: read the CSRF token from its cookie for AJAX requests.
  function getCookie(name) {
    var cookieValue = null;
    if (document.cookie && document.cookie !== '') {
      var cookies = document.cookie.split(';');
      for (var i = 0; i < cookies.length; i++) {
        var cookie = cookies[i].trim();
        if (cookie.substring(0, name.length + 1) === (name + '=')) {
          cookieValue = decodeURIComponent(cookie.substring(name.length + 1));
          break;
        }
      }
    }
    return cookieValue;
  }

  // Front desk: "Check in" buttons on the day list.
  document.addEventListener('click', function (event) {
    var button = event.target.closest ? event.target.closest('button.check-in') : null;
    if (!button) { return; }
    button.disabled = true;
    fetch(button.getAttribute('data-url'), {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'X-CSRFToken': getCookie('csrftoken'), 'X-Requested-With': 'XMLHttpRequest' }
    }).then(function (response) {
      return response.json().then(function (data) { return { ok: response.ok, data: data }; });
    }).then(function (result) {
      var row = button.closest('tr');
      if (result.ok) {
        row.querySelector('.status').textContent = result.data.status_display;
        button.parentNode.removeChild(button);
      } else {
        button.disabled = false;
        var note = document.createElement('p');
        note.className = 'message error';
        note.textContent = result.data.detail;
        row.querySelector('.status').appendChild(note);
      }
    });
  });

  // Booking form: say so straight away when a weekend is picked (the server checks again).
  var date = document.getElementById('id_date');
  var hint = document.getElementById('weekend-hint');
  if (date && hint) {
    date.addEventListener('change', function () {
      var day = new Date(date.value + 'T12:00:00').getDay();
      hint.hidden = !(day === 0 || day === 6);
    });
  }
})();
