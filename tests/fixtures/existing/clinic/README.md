# Willowbank Family Clinic — patient portal

An invented family clinic's portal. It imitates a Django 4.2 project: server-rendered templates, Django's
auth, sessions, messages and CSRF middleware, `collectstatic` output, and `APPEND_SLASH`. Patients book
and cancel appointments. The front desk sees each day's list and checks people in.

`front/` holds what the Django project deployed: `templates/` and the `collectstatic` output in `static/`
(hashed copies and `staticfiles.json`). `back/server.mjs` is a Node 22 re-implementation of the views. It
interprets the same templates with the subset of the Django template language they use. It reads and
writes the same tables, password hashes, session rows, cookies and CSRF tokens.

```
front/templates/  base.html, home.html, doctors/, registration/login.html, appointments/, staff/, 403.html, 404.html, 403_csrf.html
front/static/     css/site.css, js/clinic.js, img/*.svg, their hashed copies (site.23582cfa348e.css ...), staticfiles.json
front.sha256      sha256 of every file in front/
back/server.mjs   views, URL routing, template engine, auth, sessions, CSRF, static files
db/               schema.sql + seed.sql (SQLite, as Django's migrations made them), postgres.sql, mysql.sql (same tables and rows)
record.mjs        drives the original back end and writes journey.json
journey.json      the recorded HTTP journey (replayed by ../check.mjs)
browser.json      the same journey as browser steps (run by ../browser.mjs)
EXPECTED-ADMIN.json  what the admin must show once the site is handed over: lists, pictures, forms (checked by ../admin-check.mjs)
```

## Running it

```bash
sqlite3 /tmp/clinic.sqlite3 < db/schema.sql && sqlite3 /tmp/clinic.sqlite3 < db/seed.sql
DJANGO_SECRET_KEY=change-me DATABASE_URL=sqlite:///tmp/clinic.sqlite3 SESSION_COOKIE_SECURE=False node back/server.mjs
```

| Variable | Meaning | Default |
|---|---|---|
| `PORT` | port to listen on | `8000` |
| `DJANGO_SECRET_KEY` | signs session data and the session auth hash. Required | none |
| `DATABASE_URL` | `sqlite://<path>` | `sqlite:///db.sqlite3` |
| `ALLOWED_HOSTS` | comma-separated. `.example.test` matches the domain and its subdomains, `*` matches anything. Any other `Host` gets `400 Bad Request` | `localhost,127.0.0.1` |
| `CSRF_TRUSTED_ORIGINS` | extra origins allowed to POST (for example `https://portal.willowbank.test`) | none |
| `SESSION_COOKIE_SECURE` | `True` adds `Secure` to the session and CSRF cookies | `False` |
| `FRONT_DIR` | where `templates/` and `static/` are | `../front` |

The journey runs it with `DJANGO_SECRET_KEY=test-only-django-secret-7d9a1c4e2b8f`,
`ALLOWED_HOSTS=localhost,127.0.0.1,.willowbank.test` and `SESSION_COOKIE_SECURE=False`.

Settings that are fixed in code: `TIME_ZONE = 'America/Toronto'` with `USE_TZ = True`; the database holds
UTC, and pages show Eastern time, with daylight time. Appointments are 30 minutes, 09:00 to 19:30,
Monday to Friday.

## Signing in, sessions, CSRF

- **Login**: `GET /accounts/login/?next=<path>` shows the form. `POST /accounts/login/` (urlencoded:
  `csrfmiddlewaretoken`, `username`, `password`, `next`) answers `302` to `next`. Only a local path is
  followed; otherwise it goes to `/appointments/`. A wrong password, a wrong username or an inactive
  account (`is_active = 0`) shows the form again with status 200 and Django's message "Please enter a
  correct username and password. Note that both fields may be case-sensitive." Usernames are
  case-sensitive.
- **Session**: the cookie is `wb_sessionid`: 32 characters of `[a-z0-9]`, `HttpOnly`, `Max-Age=1209600`,
  `Path=/`, `SameSite=Lax`, and an `expires=` date. The row is in `django_session`, and `expire_date` is
  two weeks out. The session holds
  `_auth_user_id`, `_auth_user_backend` and `_auth_user_hash`, an HMAC of the password hash. A user whose
  password hash changes is signed out everywhere. Signing in deletes the old session row and makes a new
  key (`cycle_key`). `POST /accounts/logout/` deletes the row, sends `wb_sessionid=""` with
  `Max-Age=0`, and answers `302 /`. `GET /accounts/logout/` is `405` with `Allow: POST, OPTIONS`.
  `session_data` is `base64url(JSON) + ":" + HMAC-SHA256`, keyed with the secret key. This is close to
  Django's signed format, not byte-identical. A replacement only needs to read and write its own rows,
  because the journey never shares a session across back ends.
- **Messages** ("Your appointment is booked.", "Appointment cancelled.") are kept in the session and shown
  once, by `base.html`.
- **CSRF**: the `csrftoken` cookie holds a 32-character secret (`[a-zA-Z0-9]`, not HttpOnly, one year,
  `SameSite=Lax`). Forms carry a masked 64-character `csrfmiddlewaretoken`: a 32-character mask, then
  the secret enciphered with it (Django's `_mask_cipher_secret`). `clinic.js` sends the cookie value in an
  `X-CSRFToken` header for its one AJAX call. Every POST is checked:
  - an `Origin` that is neither the host itself nor in `CSRF_TRUSTED_ORIGINS` is refused;
  - a missing cookie is refused;
  - a missing or wrong token is refused.
  The answer is `403` with `403_csrf.html` ("CSRF verification failed. Request aborted."). A successful
  login rotates the CSRF secret.
- **Passwords**: Django `pbkdf2_sha256$<iterations>$<salt>$<base64 hash>`. The seed has 260000, 390000 and
  600000 iterations, from three Django versions. A sign-in with fewer than 600000 iterations re-hashes the
  password at 600000, as Django does.
- **Roles**: `is_staff` users (front desk, nurses) see every patient and appointment. Patients see only
  their own: someone else's appointment is `404`, and staff pages are `403` (`403.html`). Staff
  get `403` on the patient booking form.
- `login_required` pages send anonymous visitors to `302 /accounts/login/?next=<path and query>`. The
  path is percent-encoded and `/` is kept, as Django's `redirect_to_login` does.

## Every address the front end uses

Every page is a template, and every link and form in it goes to one of these. All URLs end in a slash.
A request without the slash, for an address that exists with one, gets `301` to the slashed address,
query kept (`APPEND_SLASH`).

| Address | Who | What |
|---|---|---|
| `GET /` | anyone | home: hours, services with doctor counts |
| `GET /doctors/?specialty=<slug>&accepting=1` | anyone | doctor list. The filter form uses GET. Both filters are optional |
| `GET /doctors/<slug>/` | anyone | doctor page. Unknown slug is 404 |
| `GET, POST /accounts/login/` | anyone | sign in |
| `POST /accounts/logout/` | signed in | the "Log out" button, a form on every page |
| `GET /appointments/` | signed in | patients: their appointments, newest first. Staff: one day's list, `?date=YYYY-MM-DD` (default today, Eastern) `&doctor=<slug>` |
| `GET, POST /appointments/new/?doctor=<slug>` | patients | booking form: `doctor`, `date`, `time` (`HH:MM`, one of the slots), `reason`. Errors are shown per field. Booking a past day, a weekend or a taken slot fails. The success answer is `302 /appointments/<id>/` with a message |
| `GET /appointments/<id>/` | signed in | appointment page |
| `GET, POST /appointments/<id>/cancel/` | the patient | confirm page, then `302` back with a message. Cancelling twice only warns |
| `POST /appointments/<id>/check-in/` | staff | AJAX from `clinic.js` with `X-CSRFToken` and `X-Requested-With: XMLHttpRequest`. It answers JSON like Django REST framework: `200 {"id","status":"arrived","status_display":"Arrived"}`, or `401`/`403`/`404`/`409 {"detail": "..."}` |
| `GET /staff/patients/?q=<text>` | staff | patient search by name or email |
| `GET /static/<path>` | anyone | static files. Templates link the hashed names from `staticfiles.json`. Hashed names get `Cache-Control: max-age=315360000, public, immutable`, others get `max-age=60, public`, all with `Access-Control-Allow-Origin: *` |

Every page also has these headers:
- `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin` and
  `Cross-Origin-Opener-Policy: same-origin`.
- `Vary: Cookie` when the session was read.
- Login and appointment pages add `Cache-Control: max-age=0, no-cache, no-store, must-revalidate, private`
  (`never_cache`).
- Pages are `text/html; charset=utf-8`.

Dates on pages use Django's formats in Eastern time: "Thursday, December 10, 2026", "Thu, Dec. 10,
2026", "9 a.m.", "7:30 p.m.". Appointment 61 is at 7:30 p.m. on December 10. That is 00:30 UTC on
December 11, so it shows on the 10th's list.

## Database

The database is as Django's migrations created it: 7 tables, 246 rows:
- `django_migrations` 19
- `auth_user` 35 (4 staff, 30 patients, 1 inactive)
- `django_session` 2 (expired)
- `clinic_specialty` 5, `clinic_doctor` 10, `clinic_patient` 31
- `clinic_appointment` 144: statuses `booked`, `arrived`, `completed`, `cancelled`; `starts_at` in UTC

`postgres.sql` and `mysql.sql` hold the same tables and rows. There, `auth_user.first_name` comes after
`username`; SQLite has it last, because Django's SQLite backend rebuilt the table when that column changed.

Rows the journey relies on:
- appointment 82: Maya Chen with Dr. Ana Ruiz, December 10, 2026, 9 a.m. Eastern, booked
- appointment 61: Owen Fairweather with Dr. Ruiz, December 10, 2026, 7:30 p.m. Eastern

## Seed accounts (test passwords)

Staff, 600000 iterations:

| Username | Password | |
|---|---|---|
| jkowalski | frontdesk-larch-7 | front desk |
| rtanaka | nurse-station-42 | nurse |
| admin | willowbank-root-99 | superuser |
| mbrandt | records-room-15 | records |

Each patient's password is `<first name>-willow-<n>`. The iteration counts mix 260000, 390000 and 600000.

| Username | Password | Iterations |
|---|---|---|
| maya.chen | maya-willow-10 | 260000 |
| owen.fairweather | owen-willow-11 | 260000 |
| lucia.moreau | lucia-willow-12 | 390000 |
| ezra.lindgren | ezra-willow-13 | 600000 |
| noor.haddadi | noor-willow-14 | 600000 |
| hamish.macleod | hamish-willow-15 | 260000 |
| ines.ferreira | ines-willow-16 | 390000 |
| tobias.brandvold | tobias-willow-17 | 600000 |
| ayesha.siddiqui | ayesha-willow-18 | 600000 |
| callum.okonkwo | callum-willow-19 | 260000 |
| yara.petrakis | yara-willow-20 | 390000 |
| mateo.valdes | mateo-willow-21 | 600000 |
| freya.nystrom | freya-willow-22 | 600000 |
| kenji.watanabe | kenji-willow-23 | 260000 |
| zainab.abubakar | zainab-willow-24 | 390000 |
| rowan.pellerin | rowan-willow-25 | 600000 |
| elif.yilmaz | elif-willow-26 | 600000 |
| silas.hartigan | silas-willow-27 | 260000 |
| anouk.vries | anouk-willow-28 | 390000 |
| dev.raman | dev-willow-29 | 600000 |
| talia.goldberg | talia-willow-30 | 600000 |
| bram.dijk | bram-willow-31 | 260000 |
| lior.ami | lior-willow-32 | 390000 |
| esme.whitlock | esme-willow-33 | 600000 |
| joaquin.ibarra | joaquin-willow-34 | 600000 |
| wren.calloway | wren-willow-35 | 260000 |
| farah.rahimi | farah-willow-36 | 390000 |
| niko.laine | niko-willow-37 | 600000 |
| ottilie.fenwick | ottilie-willow-38 | 600000 |
| ruben.castellano | ruben-willow-39 | 260000 |
| old.patient | former-willow-00 | 390000, inactive |

## Left out

These were left out because the portal's pages never reach them:
- the Django admin, and the `contenttypes`, `auth_permission` and `auth_group` tables;
- password reset and sign-up (the front desk makes accounts);
- e-mail;
- HTTPS-only checks: the strict `Referer` check, and HSTS.

The `django_migrations` rows are kept, because a Django-aware tool would look for them.
