# A 端 talks to a chat app itself — design

Owner's decision (2026-12-02): a staff member who links WeChat belongs to the 端, and has nothing to do with the harness.
A staff member's WeChat belongs to the 端 (a company's staff tool), written in the 端's own files. The harness keeps no
knowledge of WeChat for members; it gains three general abilities any 端 can use for any service.

## Harness: what is added (no WeChat in any of it)

1. **Waits** (`waits.set / stop / get` in a function). A wait is a request to a registered outside service that the
   server keeps making, outside any run and holding no database connection, up to 60 s each, and hands every answer
   (or failure) to a function of the system: `req.method = "WAIT"`, `req.wait = { key, data, status, ok, body, text,
   error }`. It repeats until stopped; the function changes it (a new cursor) with `waits.set` on the same key.
   Kept sealed in `fn_waits` (a spec may carry a token), written in the run's transaction, so a run that fails
   changes nothing. At most 50 per system. Network failures back off 5 s; a `then` run that fails, 30 s.
2. **A member's assistant from a function** (`ai.say / decide / stop / reset`; not `assistant`, which a file exports to opt out of the AI's tools). Queued in `fn_asks` in the
   run's transaction and carried out after it by the same worker: the turn is that member's, inside that member's
   rights, on the assistant of the 端 the calling function belongs to, in a conversation the function names. When
   the turn ends (an answer, a change waiting for approval, an error), the worker runs the function's `then` with
   `req.method = "ASSISTANT"`, `req.turn = { member, conversation, data, said: [...], pending, error }`.
   A file the member sent is given as a service request (`{ name, service, path, host, query, decrypt }`): the worker
   fetches it (up to 20 MB, 60 s) and opens it (`aes-128-ecb`, PKCS#7) before the turn, so no file passes through
   a run's memory. A function approving for a member is trusted code, as every function is.
3. **Small helpers**: `secrets.get / set` (sealed values per system, in the run's transaction); `qr.svg(text)`;
   `members.stamp(id)` (changes when the member's password does, or when they are turned off: `null`); a service may
   be registered for a domain and its sub-hosts (`https://*.weixin.qq.com`), a call then naming its `host`; a call
   may set `timeout` (seconds, at most 60) and send any header but the transport ones.

## The 端: what it writes (`login/_fn/wx.js`, `login/_fn/wx-event.js`, `assistant.js`)

- `wx.js` (the page, as the member): state / begin (QR code via the service, drawn with `qr.svg`) / digits /
  disconnect. Not an AI tool (`export const assistant = false`).
- `wx-event.js` (the environment): the sign-in wait (status, redirect host, digits, code refresh, 8-minute limit,
  token into `secrets`, start the message wait); the message wait (cursor, only the paired person, duplicates,
  "同意 / 不要 / 停 / 新对话", files, typing, -14 signed out); the assistant's `then` (reply in pieces of 2000).
- A collection `wms_wechat`, one record per member: stage, what to show, peer, pending, seen message ids. No secret.
- The page's WeChat sheet calls `/login/_fn/wx` instead of `/api/v1/assistant/weixin`.

## After it works

The member WeChat code leaves the harness (`assistant/weixin.rs`, `/api/v1/assistant/weixin`, `Owner::Member`).
An admin's own WeChat for the back office's AI stays: that is the harness's own. The 3 staff connected now scan again.

## Testing

Rust: a fake service on 127.0.0.1 (`HC_FETCH_ALLOW_PRIVATE=1`) — a wait loops and changes its cursor, stops; a
say runs a stand-in model and the `then` sees the answer and a pending change; decide approves it; a file is fetched
and decrypted; secrets seal; a failed run keeps nothing. The 端: a local preview with a fake WeChat in
node — scan, digits, text, a picture, approve a change, disconnect — then a copy of live before going live.
