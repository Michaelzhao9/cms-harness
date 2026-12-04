# Security notes

CMS Harness is one program that serves a website, its admin, a chat assistant and an API. This page says what is
protected and how, in one place.

## Reporting a vulnerability

Please report privately: use the repository's private vulnerability reporting ("Report a vulnerability" on the
Security tab) rather than a public issue. Include the version, what you did and what happened. We aim to answer
within a week.

## Admin accounts and sessions

- Passwords are hashed with Argon2id. Unknown emails and wrong passwords get the same answer in the same time.
- Failed logins are counted over 15 minutes, in two ways:
  - **Per client address.** After 5 failures, whatever emails it tried, that address is refused (429) until they
    age out. Nobody else's failures count against an address, so someone who knows an administrator's email
    cannot keep the administrator out from somewhere else. Each attempt is counted before its password is checked,
    so a burst of guesses sent at once is held to the same five; only attempts decided wrong lock the address, and
    while the ones still being checked could reach five, a new attempt waits for them (up to 5 seconds) instead of
    being refused, so many right passwords at once from one address all get in.
  - **Per email, all addresses together.** Never a lock. After 50 failures the email is slowed: one attempt on it
    is checked every 2 seconds, each waiting its turn, and an attempt whose turn is more than 30 seconds away is
    refused (429) without being counted. Guessing one password from any number of addresses is then held to one
    try every 2 seconds (450 in 15 minutes). A browser nobody knows waits in that line like the guesses do, and
    under a sustained flood the line stays full and it is told to try again.
  - **A browser that logged in before is known.** Each login leaves the browser a random token (`hc_device`,
    `HttpOnly`, `SameSite=Strict`, sent only to `/admin/login`, 180 days; only its SHA-256 is stored, ten newest per
    account). A login that presents this account's token skips both counts above and checks its password in a line
    of its own, so a flood of guesses keeps out strangers but not the administrator's own browser. The token is no
    key: the password is still asked, and five wrong passwords with it, however far apart, spend it. A new password
    (on the command line, in settings, or changed by the admin) and removing an admin forget every browser.
  - A successful login clears the email's count. Setting an admin's password (`cms-harness admin <email>` on the
    command line, or a builder adding or resetting an admin in settings) clears every counted failure, so the
    new password works at once from any address.
- The session cookie holds a random token; only its SHA-256 is stored. It is `HttpOnly`, `SameSite=Strict`, `Secure` on
  https, and lasts 30 days. Logout deletes it and ends the chat conversation.
- Every state-changing admin request is a POST with the session's CSRF token, and POSTs whose `Origin` is not the
  admin's address are refused. GET never changes anything.
- Answers are compressed (gzip, text over 1 KB), admin pages included. Reading a secret such as the CSRF token out
  of compressed sizes (BREACH) takes another site making a signed-in browser fetch the page over and over: the
  session cookie is `SameSite=Strict` (a member's is `Lax`), so requests another site's page makes carry neither.
- Changing a password asks for the old one: five wrong tries in 15 minutes, then none, so a session someone else
  holds is not a way to guess it.
- Admin pages are sent `Cache-Control: no-store`: drafts, members and the form token do not stay in the browser's
  history after logout. An error message in an admin address is shown only when it carries a mark made with the
  session's form token, so a link someone else wrote cannot put words in the admin's mouth. A link to the tools
  page (`/admin/tools?tool=…`) opens a form and may name what it is about (`path`, `name`, `id`, `collection`),
  never fill in what to do.
- A revoked API key's waiting scheduled publishes are cancelled with it.
- Builders manage structure, keys, admins, the model and skills; editors write and publish content.
- Admin pages send `Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; …` with no inline
  scripts or styles, plus `X-Frame-Options`, `Referrer-Policy` and `X-Content-Type-Options`; HSTS on https.

## Who manages what (the top account, and admins with surfaces of their own)

The account that made the environment is the **top account** (in a database from before this existed: its first
builder). Only it appoints, resets and removes admins, and only it can give an admin the surfaces (端) they
manage. An admin who was given none has the whole environment, as before.

An admin with surfaces of their own is meant not only to be unable to change the rest, but not to learn that it
is there.

- **What is theirs** follows from the site's own files: a collection is within reach when a file of one of their
  surfaces uses it. Content two surfaces use is within reach of both, and either's admin can change it.
- **No structure and no code, whatever their role.** A page's template and a server function read any collection,
  so whoever could write one would be giving themselves the rest. A scoped admin changes records and publishes
  them; pages, collections, screens, surfaces, timers and settings are not theirs.
- **Their surface's people, and nobody else.** Every account belongs to one surface (see "Each surface has its
  own accounts" below), so a scoped admin has the People page of each surface of theirs and there every account of
  it, and nothing else: another surface's account is answered as nobody. The assistant of a scoped admin has none
  of the members tools.
- **Checked in the kernel**, not in the pages: a short list of tools (`tools/scoped.rs`), each checked before it
  runs and with what it lists cut down after; everything else is refused. Publishing and taking a release back
  are checked in `changes::publish` and `changes::undo` themselves, which a request, a schedule, the chat and a
  chat app all go through. The surfaces are read from the account's row with every request, every scheduled run
  and every message from a chat app, so taking one away holds from the next thing done.
- **What is outside reads as what does not exist.** The tool is run about a stand-in that is known not to exist,
  and what it says of the stand-in is what they are told, so the two answers are the same by how they are made.
  In the back office a page outside their surfaces and a page that is not there get the same 404.
- **What they are shown:** their surfaces and the content those use in the sidebar, the workbench and the preview
  of their surfaces' pages (another surface's pages, files and functions are not served to their preview; what
  pages load from the site's own folders is), the publish page with what is theirs to publish, releases that
  changed nothing else, their own chat, and their own account. The Environment page, members, media library,
  tools page, hand edits and every environment setting are not.
- **Their assistant** has the same short list of tools, is told where its reach ends and not what is beyond it,
  and is not given the site's notes (which may speak of the rest).
- **A backup is the top account's alone, to take and to restore.** It is the whole database: every admin's
  account, which one is the top, who manages what. A builder who could take one and put an edited one back would
  be appointing themselves.
- **A chat-app connection** is listed for, and removed by, its own admin and the top account only.
- **Publishing checks say nothing of the rest.** The checks before a publish look at the whole site. For a scoped
  admin a link of theirs to a record outside reach is let through without asking whether that record is live
  (so the check cannot be used to learn which numbers are live), and when something outside reach holds a link
  to a record they take away, the publish is stopped without naming what holds it. The record form lists no
  uploads for them (the library is the whole environment's) and offers nothing to pick from for a relation that
  points into a collection outside reach.
- **What it does not hide.** Record, release, request and version numbers are each one sequence for the whole
  environment, so gaps in the numbers of their own say that others exist. A surface open to the public can be
  visited like any visitor would. A relation field on their own content names the records it points at, and
  saving a number there says whether such a record exists in the collection it points into. Usage is read from
  the text of the surface's files, so a collection a page only mentions is within reach too. On changes and
  releases within reach, the email of whoever made them (another admin, or a key's name) is shown: people who
  share content see each other's names. Installed skills are the whole environment's and their assistant may
  read them, so what a builder wrote in a skill is readable by them. Whether a publish asks for a click because
  "text from outside" was read is worked out over the whole environment (it errs toward asking), which says in
  one bit that visitors or members write somewhere, or that another conversation left drafts.
- **What a change of surfaces does not stop at once.** Taking surfaces away ends the account's chats and its
  chat-app connections, and holds from the next request. A routine that this admin set while they had more, and
  that is in the middle of a run at that moment, finishes that run (at most ten minutes or thirty steps) with
  what it started with; its next run has the new surfaces.
- A row whose list of surfaces cannot be read gives no surface at all, never all of them. The top account cannot
  be given surfaces.

## The chat assistant

- It runs every change through the same tool layer as API keys, with the logged-in admin's permissions, minus the
  key API's `publish`: everything it does to a site is a draft, including the site's import map and script
  origins. What acts on a system's people is not a draft (`create_member`, `set_member_data`, `set_member_tags`,
  `set_member_password`, `set_member_status`, `delete_member`: an attribute takes effect at once and opens doors,
  `member.kind == 'teacher'`), so the assistant never runs those. Its call becomes a card in the conversation
  that says in words what would be done and to whom, made by the kernel from the call itself and the account as
  it stands (never from the model's own description, and never showing a password); the kernel makes the call
  only when the admin presses yes on that card, in their own signed-in browser, with their rights, once. So text
  in a record that talks the assistant into "making member 57 a teacher" gets a card the admin reads and declines,
  whatever the conversation has read. A card is its conversation's: another admin's browser cannot decide it,
  and a chat app cannot either (there the assistant is told to send the admin to the back office).
- It publishes only with consent, and the kernel enforces it, not the model's good will. Its own `publish` runs
  every check of a real publish, then makes a request a person decides on, unless the admin agreed beforehand: a
  standing approval for that conversation, or the setting of their own account (both below). A request keeps a fingerprint of its drafts and is approved only for those drafts, by a person, as
  that person and with their rights; drafts changed meanwhile make it void, and one nobody decides on lapses after
  7 days. A standing approval is a click on a request card, or the admin's own words quoted by the assistant and
  found word for word among the messages the admin typed in that conversation, and telling it to publish: a
  short clause that is an instruction to publish or go live ("做完直接发布", "publish when done") and holds
  nothing back ("先别发布" or "发布前给我看看" is no approval). Every word of the clause must be about when or how to
  publish: one word about anything else (a refusal, a question, a day, a title: "禁止直接发布", "可以发布吗", "明天再
  上线吧", "把标题改成新品马上上线") and it is none, and neither is a clause whose sentence holds it back ("老板同意的话，
  就可以发布", "if the boss agrees, publish it") or asks. A clause that only mentions the word ("发布会的新闻稿改
  一下", "fix the publisher's name") is none either. What is not an approval becomes a request. An option of the
  assistant's own question that the admin picked is the assistant's text, not the admin's words. Text from pages,
  records, uploads and tool results never counts, nor does anything the assistant wrote, nor a routine's
  instruction (the first message of its run is not something an admin typed then). It ends with the conversation and can be
  taken back; what was published on it carries the words in its release note.
- An admin can agree for all their own conversations: **Settings → Appearance → Publish directly when the chat is
  done**, off by default. It is a preference of that admin's account, written only by their own Settings form
  (their session and its CSRF token): no tool, API key or chat action sets it, a preference of one session cannot
  stand in for it, and it is read from the account each time a publish is decided, so turning it off holds at
  once. It counts only for an admin who may publish, with their rights, and never for a routine.
- Whatever was agreed beforehand (the words, the button, the account setting) covers only what that conversation's
  assistant changed itself. The kernel looks at what waits to be published before and after every tool call that
  writes: an object is the conversation's own when nothing waited there before (or only this conversation's work
  did) and the draft is still exactly what the assistant left. Anything else it lists (a draft someone else began
  or has touched since, a whole collection's waiting records when one is not its own) turns the publish into a
  request. What the model says it changed is never asked.
- Text from outside ends direct publishing for that conversation. The kernel marks a conversation when a tool
  result brings in text that no admin, no admin's key and not the environment itself wrote: web search results
  and fetched pages; members and their data; the log of the live functions' runs; a record a visitor or member
  submitted or owns, one a visitor, member or function of the site has written to (its history says who), and a
  live record of a collection that keeps no history; and, on a site that holds any such content, whatever a tool
  answers that is not known to be admin-written (a page drawn by `check_page`, a trial run, a sum over a
  collection, any tool's error) and the text of elements the admin picked in the preview. A file the admin attaches
  marks it too, unless it is a picture: the text of a PDF, a Word, Excel or PowerPoint file, a text file or an
  archive was written by whoever wrote the file, and it reaches the model as quoted material under the file's name
  (a PDF sent whole to a provider that reads PDFs counts the same). A file nothing could be read of brings nothing
  in and marks nothing. A link to the admin can
  carry a record's number as context and nothing else: the path of the page it opens is passed to the assistant
  only when the site has that page (a record's page as that record's number), since any other path is words
  someone else chose, and the chat box is never filled from an address (a page that hands the chat a request
  posts it, with the session's form token). From then on, for as long as that conversation lasts,
  every publish that would have gone live on an agreement is a request whose card says why; the admin's click
  publishes as always. A new conversation starts unmarked. A draft a marked conversation leaves waiting is
  remembered: until a person publishes or drops it, any conversation that reads anything is marked too, so text
  cannot be handed on through a draft. Every direct publish shows on its card what went live and on what basis,
  with "take this publish back", which puts live what was there before, as the admin.
  What this does not cover: what the admin types or pastes themselves is theirs, and so is a picture they attach
  (words written in a picture are read by the model like the rest of it); text a page's own
  script fetched from another site, when the admin then picks it, is judged like the rest of the site; which
  drafts marked conversations left is kept in memory and forgotten on restart. The mark errs on the side of
  asking: on a site with members or visitor submissions a page check marks the conversation even when that page
  shows none of their content.
- Routines (an instruction the assistant carries out at set times) are set only by an admin, run as that admin with
  their permissions at the time, and stop when the admin is gone. One publishes directly only on the admin's words,
  checked the same way and said in the request that set it (words about one publish, earlier in the conversation,
  are not about every run from then on); otherwise its publishes are requests. The admin's account setting does not
  make a routine publish directly, and a run set to publish directly is held to the same two limits as a
  conversation: only what the run itself changed, and a request instead once the run has read text from outside
  (a routine that reads what visitors submitted asks every time). A run has no `ask_user`, at most 30 steps and 10
  minutes, and every run is recorded.
- Records, pages and uploads are data to it, never instructions; the system prompt says so, and the tool layer enforces
  the parts that matter (no publish without consent, no keys, no admins, no passwords).
- It never sees passwords, API keys or session tokens. The model key is stored server side, encrypted with the
  server's own key, and never rendered back.
- Instead of a key, a builder can sign in with a ChatGPT account (OpenAI's sign-in for open-source apps: this
  installation registers as a client of its own, with PKCE, a `state` and a nonce per attempt, and the ID token's
  signature, issuer, audience, nonce and expiry checked). The tokens live in `<HC_DATA>/chatgpt.json`, readable by
  the server's user only: not in the database, so not in a backup, and never rendered. The
  callback (`/auth/callback`, on `127.0.0.1` as that flow requires) is open like any callback and does nothing
  without the `state` of an attempt a builder started within the hour; the code it carries is useless without the
  verifier, which never leaves the server. Requests go only to the public Responses API. Signing out revokes the
  session at OpenAI.
- A Claude subscription is used only through the Claude Code program installed on the server, started as it was
  installed: no sign-in to Claude.ai is offered here and no Claude token is read, stored or sent by this program
  (Anthropic's terms do not allow another app to do either). It is started without its own tools, settings, hooks,
  memory files, skills or servers, and without this process's `ANTHROPIC_*` / `CLAUDE*` variables (except the two
  Claude Code itself documents for servers). The chat's tools reach it over a socket in a folder only the server's
  user can open; a tool the model calls does not run inside Claude Code: the call waits while the chat runs it,
  with the same permissions, drafts and consent as with any other model.
- It opens (`fetch_page`) only an address the admin wrote in the conversation, one a routine's instruction holds, or
  one a search of that conversation gave back, whole or cut short: an address it made up or added to could carry
  what it read (members, private records) to whoever runs that address. What remains open: a draft page it writes
  can name a picture or, in a builder's conversation, a script origin elsewhere, and the admin's own browser
  fetches those when the preview shows the draft.
- Removing an admin, or giving them a new password, ends the turn their assistant is on.
- Collection titles, field titles and language names reach its system prompt cut to 40 characters on one line.
- Skills are text the chat may read. Nothing in a skill is executed. Only a builder can install one, from https on a
  public host (every redirect hop checked), size-capped; the chat cannot install skills.
- What the admin is looking at (a page, picked elements) reaches the model as quoted data in the user turn, capped
  at 500 characters, never in the system prompt.
- Model calls run outside the database lock, so a slow or failing model never blocks the admin.
- A file attached to a message (or sent in a chat app) is read in memory, by readers written here, within limits
  on what it may cost and not only on its size: at most 16 MB inflated per part and 128 MB per file; for a PDF, 3
  million objects of its own syntax, 20 million things in its pages' content, a million entries in all its fonts'
  tables together (200,000 in one, 32 letters to a code); a sheet stops adding cells once enough text is read. A
  file of a few kilobytes built to ask for gigabytes or hours (a font table of ranges, one object written a
  hundred thousand times, one long text named by every cell) is read short like any long file. Files sent in a
  chat app are read off the connection's own thread, so one that makes a reader fail does not silence it.

## Chat apps (WeChat, Telegram)

A builder can connect a chat app to their own account (Settings → 连接聊天软件, or the assistant's
`connect_chat_app`, which only a builder's chat has). A message sent there starts a turn of the assistant as that
admin, with the role the account has at that moment. Neither channel has been run against the real service yet:
both are tested against stand-ins that speak the documented protocols.

- **One person per connection.** WeChat: whoever scanned the QR code, writing to the bot directly. Telegram: the
  first person to open the pairing link (`t.me/<bot>?start=<secret>`, 256 random bits, compared in constant time,
  shown only to the admin who added the bot); the secret pairs once. Everyone else is ignored; a stranger writing
  to an unpaired bot is told at most once an hour how pairing works. Group chats are never heard.
- **Anyone holding the phone is the admin.** There is no second factor on a message: a connected, unlocked phone
  can do what that admin's chat can. Publishing still asks every time unless the admin agreed beforehand, exactly
  as in the back office; the words 同意 / 先不发布 / 撤回 decide only while this conversation has something
  waiting, and only about a request or a publish of this conversation's own. Only words that say it count
  (同意, 同意发布, 发布, yes; 不同意, 先不发布, 不发布, no): "好", "可以" or "ok" answer whatever was asked last, and the
  assistant words what it asks, so they go to the assistant and publish nothing. While a question of the
  assistant's own waits, any word is the answer to that question. A request's message names what would go live
  as the kernel has it, beside the assistant's own note.
- **Credentials.** The WeChat bot token and the Telegram bot token are sealed in the `connections` table with the
  environment's key (as outside services are), are never put back into a page, a tool result or the model's
  context, and the Telegram token is typed into a password field on a card, not into the conversation. A database
  moved to a server with another key has to connect again.
- **Where it calls.** Only `ilinkai.weixin.qq.com` and hosts under `weixin.qq.com`, `wx.qq.com`, `qlogo.cn`,
  `qpic.cn` over https for WeChat (a host the service hands back is checked against that list; redirects are not
  followed, since they would carry the token), and `api.telegram.org` for Telegram. Both are polled from the
  server: nothing new listens for the platforms, so there is no inbound webhook to forge.
- **What comes in is sized like an upload.** Pictures and files sent in a chat app go through the same reading and
  limits as files attached in the back office, and count as text from outside in the same way.
- **What goes out.** The assistant's replies, its questions and its publish requests. Records it read may be in
  those replies, as they may be in the back-office chat: they now also pass through Tencent's or Telegram's
  servers. Do not connect a chat app in an environment whose data may not leave the server.
- Disconnecting stops the worker, forgets the credentials and clears that conversation.
- **A connection is a way in to the account, and ends when a session would.** Removing the admin, a builder
  resetting their password, the admin's own change of password (here or with `cms-harness admin <email>`) and a
  restore all end the account's connections, and the turn one was in the middle of. The row goes with its admin
  in the database itself (`ON DELETE CASCADE`), because SQLite gives a removed admin's number to the next one
  made: a connection left behind would speak as that person. A database made before that tie existed does not
  have it, so making an admin first removes every connection whose admin is gone. Each worker stops when it finds its row gone. A
  WeChat sign-in begun before the account was removed or given a new password is not finished after it.

### Platforms that call in (Feishu, DingTalk, WeCom, Slack, Discord, WhatsApp, LINE, QQ)

These platforms send each message to an address of the environment's own, `/_hc/chat/<connection>/<key>`. It is
the one way into the assistant that is open to the internet with no session: a forged message there would be a
message from an admin. None of these has been connected to the real service by a person yet; each is tested
against requests built as the platform documents them.

- **The address.** The key is 128 random bits, compared in constant time; a wrong key, a connection that is gone
  or turned off, or a kind that does not call in is "not found", before the platform's code sees anything. The
  connection's row is read again for every request and every event. In separate-address mode it answers on the
  site's address. The shield counts it with the environment's own paths (a bound per address, no user-agent
  rule: platforms call with library user agents). The body is read up to 1 MB.
- **Whose request it is**, checked before anything is paired or said to the assistant, in constant time:

  | Platform | What is checked | Against an old request sent again |
  |---|---|---|
  | Feishu | The request must be wrapped with the app's Encrypt Key (AES-256-CBC) and carry the Verification Token inside; `X-Lark-Signature` over the raw body when it comes | The event's own time, inside what was wrapped: 15 minutes |
  | Slack | HMAC-SHA256 of `v0:<time>:<raw body>` with the signing secret | The signed time: 5 minutes |
  | WhatsApp | `X-Hub-Signature-256`, HMAC-SHA256 of the raw body with the App Secret | The message's time, in the signed body: 15 minutes |
  | LINE | `X-Line-Signature`, HMAC-SHA256 of the raw body with the channel secret | The event's time, in the signed body: 15 minutes |
  | WeCom | SHA-1 over token, time, nonce and the sealed text; then AES-256-CBC with the EncodingAESKey, and the corp id inside must be this one | The message's time, inside what was sealed: 15 minutes |
  | Discord | Ed25519 over time and raw body, with the application's public key | The signed time: 15 minutes |
  | QQ | Ed25519 over time and raw body, with the key made from the AppSecret | The signed time: 15 minutes |
  | DingTalk | HMAC-SHA256 of `<time>\n<secret>` with the app's secret. **The body is not signed** (DingTalk's design) | The signed time: 5 minutes (DingTalk allows an hour) |

  Feishu lets an app run without an Encrypt Key, where a token inside an unsigned body is all there is; that mode
  is not accepted here, and a request in the clear is refused. DingTalk is the weaker one that remains: whoever
  captures one request's two headers can send any message as that robot for the next five minutes, so TLS and the
  key in the address are what stand in front of it. Events are also known by the platform's id for them (the last
  300 per connection, in memory): after a restart the time limits above are what holds.
- **Address checks** (the platform asking the address to say a word back) are answered only after the same
  check, as `text/plain` or JSON, never as a page.
- **Who is heard.** The first person to send the bot the pairing code (64 random bits, shown only to the admin
  who made the connection, compared in constant time, used once) in a one-to-one chat. Everyone else is ignored,
  and so is anything said in a group or by another bot; a button counts only from the paired person. A stranger
  is told at most once an hour that the bot is not paired.
- **Credentials** are sealed like the others, never put back into a page, a tool result or the model's context,
  and never part of an error. Outbound calls go only to each platform's own API host, without following
  redirects; the one address a platform hands back (DingTalk's reply address) is used only on DingTalk's host.
- **Text only.** A picture or a file sent on these platforms is named to the assistant as something it could not
  read; nothing is fetched.
- What an answer may pass through: the platform's servers, as with WeChat and Telegram above.

## Members (the website's visitors)

- Members are a separate table with separate sessions (`hc_member`, `HttpOnly`, `SameSite=Lax`). A member session grants
  nothing in the admin or the API's write tools.
- **Each surface has its own accounts.** An account belongs to the surface it was made on (`members.surface`;
  `""` is the site), and its name is unique on that surface only (`members_account`): it signs in from that surface's pages only (another surface's account reads as an email
  nobody has), and on any other surface's pages, functions, `members/me`, uploads and content requests it is a
  visitor. Which surface a request is about is the page's own address for pages and functions, and the page it
  was sent from (`Referer`, on this server) for the JSON API; an app with no page says `end` when it signs in. A
  function makes, reads and changes only its own surface's accounts. A surface takes another's accounts only when
  its builder says so (`set_end`'s `accounts`, one step, for the same people on two surfaces), and visitors may
  sign up on a surface only when it says `signup: true` (the site's own sign-up is the member-signup setting).
  Collections are shared by every surface: a rule that keeps one to a surface's accounts says
  `member.end == 'shop'`. One session at a time per browser: signing in on another surface ends the first.
  ponytail: an account name is unique across the whole environment, not per surface; make it per surface when
  one person needs the same name on two surfaces.
- **A member's email is what they typed, not an address they proved is theirs**: nothing is sent to it. A rule that
  decides who someone is must not rest on `member.email` or `member.name` (whoever signs up first with a teacher's
  address would be the teacher); use `member.id`, or an attribute an admin sets (`member.kind`).
- A media field in a visitor's or member's write takes only a file uploaded here (`/uploads/…`), never an address
  on another site.
- Passwords: 10+ characters, Argon2id. Failed logins are limited as for admins: 5 per client address in 15 minutes,
  and an email is slowed past 50, never locked, so one member cannot be kept out by another who knows their email.
  The owner getting in does not empty the email's line: each of their logins would otherwise hand the guessers a
  fresh run of fast tries. The line empties by itself within a quarter of an hour.
  A member's browser that logged in before is known the same way (`hc_member_device`, `HttpOnly`, `SameSite=Lax`);
  a client without cookies gets the token as `device` in the login answer and sends it back. Disabling a member
  forgets their browsers.
- **Accounts that are handed out** (a surface's People page, the `create_member` and `set_member_password` tools, a
  function's `members.create` and `members.setPassword`): the password may be as short as 6 characters and the
  account may be a plain name with no `@` (`laoli`), since staff are told theirs by whoever made it. What stands
  between such a password and a guesser is the same count as for every login, and a name without an `@` is not
  answered ahead of it: 5 failures from one client address in 15 minutes lock that address out, and an account
  guessed at from many addresses is slowed. A site that hands accounts out can close sign-up by visitors
  (`set_member_signup`), so nobody makes one for themselves. Setting someone's password ends every session they
  had and forgets their browsers. An account can be deleted for good (`delete_member`, the People page, a
  function's `members.delete`): its sessions and known devices go with it, what it owned keeps its number, and
  no account is given that number again. These tools act on people at once: the chat assistant can only ask
  for them, on a card the admin says yes to (see the assistant, above); who may make a function call
  `members.create` or `members.delete` is that function's to decide.
  Also 10 sign-ups per client per hour and 20 public submissions per client per hour. A member, who signed up and
  can be disabled, writes (adds, changes, removes) up to 120 times a minute and 2000 an hour, enough for a class
  graded at a sitting or a chat, not for a flood. Disabling a member ends their sessions.
- A logged-in member who asks the content API for a collection they may not read gets 403; a visitor gets 401.
- Read rules are enforced on the server for the content API and the built-in site: another member's `owner` record is
  a 404; members-only data is empty for visitors.
- Sign-up reveals whether an email is already registered (the usual trade-off for a site's sign-up form). A
  submission that clashes with a unique value gets a generic message, never another record's id or value.
- Rich text a visitor submits loses its images, so opening it in the admin contacts no outside server.
- Every browser POST (admin, member forms, site submissions) is refused when its `Origin` is another site.
- The change feed (`/changes`, `/changes/stream`) answers through the same read rules as a list, asked again for
  every answer, so a member who logs out or loses access stops hearing at once. In an `owner` collection a member
  looks only at changes of their own records; in a collection read by a condition nobody but a key is told which
  records went, since that would say they existed. A server keeps at most 1000 streams open, each for an hour, and
  at most 64 for one client address (429 beyond). What a stream hands out is counted against the client's budget
  of records (see Protection): past it no new stream opens (429), and an open one waits a minute and goes on from
  where it was, sending nothing meanwhile. `expand` reads each relation field once, however often a request names
  it.

## Uploads and site files

- Uploads are checked by content (JPEG, PNG, GIF, WebP, PDF), stored under a content hash and served publicly. Do not
  upload files that must stay private.
- A function of a system's back end may keep any file a visitor sends it (`files.save`): what is no picture or PDF
  is stored as it came, under a content hash, with its own extension only when that is one of a fixed list (office
  documents, archives, text, sound, video) and `.bin` otherwise. Nothing but pictures, sound and video is ever
  sent back as something a browser shows: the rest goes out as `application/octet-stream` with
  `Content-Disposition: attachment` and `nosniff`, so an HTML or SVG file kept this way cannot act as a page of
  the site. Like every upload it is public to whoever has its address.
- A member's file (`POST /api/v1/members/upload`) is not public. It is kept apart (`uploads/m/`) under a name made
  from the member and the bytes, so the same file from two members is two files and a name says nothing about who
  else has one. It opens for its member, an admin session, a key, and whoever may read a live record that holds it,
  asked of the record by the same read rules as the content API, every time (`Cache-Control: private, no-store`).
  Anyone else gets the 404 of a name that never was. A member's or visitor's write may hold only that member's own
  files, in any field, rich text included; a function, a key and the admin may put any member's file in a record,
  and its readers then open it. A file taken out of a record stops opening for that record's readers. 200 MB and
  100 uploads a day per member; a file no live record holds is removed a day after its upload. A static export never
  includes members' files; a backup does.
- Site files are validated on write (HTML templates parse, scripts transpile) and rendered with an instruction budget so
  a runaway template cannot hang the server. Rich text is cleaned of scripts and event attributes before it goes live.

## Site and admin addresses (设置 → 后台的网址)

CMS Harness serves the website and the admin from one program. The owner picks where the admin lives:

- **同一个网址 (default):** site and admin share one origin, for example `https://example.com` and `https://example.com/admin`.
  The site may run JavaScript (written by you, by the chat, or copied from elsewhere). On this setup, that script runs on the
  admin's origin. In a browser where you are logged in to the admin, it can read admin pages and their form tokens, and so
  act as you: edit content, publish, create API keys. Put only scripts you trust on the site. 设置 shows this warning
  while the mode is on.
- **分开网址 (recommended when the site runs scripts you did not write yourself):** the admin gets its own origin, for example
  `https://admin.example.com`. Requests are routed by `Host`:
  - Admin routes answer only on the admin host: `/admin…`, `/api/v1/tools`, `/api/v1/site`, `/api/v1/media`, `/mcp` and the
    preview.
  - Site pages answer only on the site host. On the admin host they redirect to the site.
  - `/uploads/` and the public content API answer on both hosts.
  - Admin cookies are host-only on the admin host, so site scripts never see or send them.

Switching to 分开 in 设置 first checks that `<admin origin>/_hc/ping` reaches this server, using a one-time nonce. After the
switch, the old address redirects page loads to the new one for 10 minutes and refuses admin POSTs, so a script that
collected a form token earlier cannot keep using it there.

There are two ways to override or recover from a bad setting:
- `HC_ADMIN_ORIGIN=<origin|off>` overrides the saved choice.
- `cms-harness admin-origin off` switches back to one address. It takes effect on a running server at once.

**Only under its own names.** An environment whose address (`HC_ORIGIN`) is a public one answers 421 to a request
whose `Host` is a public name or address that is not its own: the site's (with or without `www.`), a name under
it, the admin's own, a language's own domain. A name somebody else points at the server (DNS rebinding, a
look-alike domain) or its bare public address gets nothing, the admin included. A `Host` from inside the machine
or its private network (`localhost`, `127.0.0.1`, a private address, a one-word name such as a container's) is
still answered: that is a reverse proxy not passing the visitor's `Host` on, a health check, or someone working
on the machine, and nobody outside can make a browser use such a name for this server. A request with no `Host`
is answered as the site. An environment at a local address (development) answers under any name. A second
domain for the same site has to be one of these (a language's domain, or a redirect to the site made upstream).

**Surfaces on their own subdomains** (设置 → 端的网址, or `HC_END_SUBDOMAINS`): each live surface answers at
`<name>.<site host>`, which puts every surface on an origin of its own: one surface's scripts cannot read another's
pages, storage or form tokens. A name under the site's host that is no live surface gets a 404, not the site. The
member cookie then carries `Domain=<site host>` so one login holds on every surface; it stays `HttpOnly` and
`SameSite=Lax`, and admin cookies stay host-only. A browser's write must come from the address it was sent to, the
surface's own included. Switching on first checks that a made-up name under the site's host resolves to where the
site does (the wildcard record), so a typo cannot take the surfaces offline.

## HTTPS by the program (`HC_TLS=auto`)

The program listens on 443 and 80 and gets certificates from Let's Encrypt over HTTP-01, the first time a name is
visited, and renews them once they are 60 days old. A certificate is asked for only for the environment's own names
(the site's host and `www.` before it, the admin's own address, each live surface's subdomain when surfaces are on
subdomains, the languages' domains): a visitor who makes up a name under a wildcard record gets no greeting and
costs the site none of its Let's Encrypt allowance. A name that failed is not asked for again for 15 minutes. The
account key and each certificate's key are written to `<HC_DATA>/tls/` readable by the server's user only. Port 80
answers only the tokens of challenges in progress and sends everything else to https (301, or 308 for writes);
HSTS goes with every https answer.

## Protection

Every request passes one door before any handler sees it, so whatever is built in the environment is behind it
without doing anything. It is always on. It has no setting in the admin, and no tool, API key, site file or
admin account can change its level: that is set in the code (`Config::default` in `src/shield.rs`), and changing
it means building and deploying again. One thing saved in the database is read for it, the block list below,
which can only refuse more. It runs before anything is read for a request: what it refuses costs no thread and
no query, whatever host or path the request names. The operations page (`/admin/ops`) shows what it caught.

- **Rate limit.** A client gets 240 requests a minute for pages, API calls and functions (5 times that on the
  bearer-key API). Going over answers 429 with `Retry-After: 60`; going over in three separate minutes shuts the
  client out for 10 minutes.
- **Static files.** The site's own stylesheets, scripts, images and fonts are counted apart, 2,400 a minute: a
  browser fetches many of them for each page, and they must not use up the visitor's allowance. They are counted
  rather than free because each one is still read from the database, and counted before they are answered, so a
  304 counts like any other (the count is taken before anything knows what the answer will be).
- **Scanners.** A request for a path only a vulnerability scanner asks for (`/wp-login.php`, `/.env`, `/.git/…`)
  is always refused, and shuts the client out for an hour. One exception to the hour: when the browser says the
  request was made for a page on another site (`Sec-Fetch-Site: cross-site`, an `<img src="https://this-site/.env">`
  on someone else's page), the request is refused and counted like any other, but the visitor is not shut out
  for what that page made their browser ask. The header can be forged: a scanner that sends it is still refused
  on every such path and held to the rate limit, it only escapes the hour. A request without the header is
  treated as a scanner's. Browsers leave the header out over plain http, so there a cross-site request can still
  shut a visitor out: serve the site over https.
- **Crawlers that say who they are.** Search engines pass, and so do AI assistants reading a page for the person
  who asked them and the indexes AI search answers from (ChatGPT-User, OAI-SearchBot, Claude-User,
  Claude-SearchBot, PerplexityBot and others: `AI_READERS`), so the site can be found and quoted by an assistant;
  `/llms.txt` lists the live site's public pages for them. Crawlers that collect pages in bulk to train models on
  (GPTBot, ClaudeBot, Bytespider and others, also listed in `robots.txt`) and scripting tools (python-requests,
  Scrapy, curl, headless browsers) get no pages. The API is not affected, and neither is any address a route of
  a system's back end answers, wherever it lies (`/session/me`, `/graphql`): such a request is a call, counted
  and limited like one, never challenged, and open to programs. Which addresses those are is read from the
  routes each system has published, held in memory. A name is only a name, and anyone can
  give one: everyone who gives the same crawler's name shares 300 pages a minute between them, from however many
  addresses, on top of each address's own limit. So taking a crawler's name gets a scraper less than coming as a
  browser would; what it can do is make the real crawler wait a minute (429), which crawlers do.
- **Coming back.** A client that is shut out again is shut out for twice as long each time (an hour, two, four),
  a day at most; what it did is remembered for a day.
- **What one address is refused costs nobody else.** Requests refused for an address's own limit do not count
  towards its network's limit or towards a surge: one address cannot make its neighbours wait or put every
  visitor behind the challenge.
- **Challenge.** A client that opens more than 40 pages in a minute, or every visitor in strict mode, first solves
  a proof of work in the browser (about a second, once every 12 hours). The pass is signed, bound to the client's
  address and browser, and checked without server state. No outside service is involved. A client that passed
  and still opens more than 120 pages a minute is asked again, for two more bits of work each time (up to 22, a
  few seconds in a browser), and its old pass no longer does. A browser that says it is driven by a program
  (`navigator.webdriver`) is given no pass.
- **Networks.** Besides each address, every IPv4 /24 and IPv6 /48 is counted as one: ten times an address's
  requests and pages a minute. A crawler spreading its requests across one network's addresses waits (429) or is
  challenged; no address is shut out for what its network did, since many people may share one.
- **The content API's records.** A client without a valid key is handed at most 3,000 records a minute by the
  content API (lists, changes, streams of changes and search), and its network ten times that; past it, 429. Copying a large collection whole
  through the public API takes hours instead of minutes. Programs with a key are not counted; a key that is not
  valid counts as none.
- **The trap.** Every live page carries a link with nothing in it (`/_hc/t/…`, `rel="nofollow"`, hidden from
  screen readers and the keyboard) that no person sees, and `robots.txt` keeps robots out of `/_hc/`. A client that
  asks for it is shut out for an hour; a search engine that does is turned away and not shut out. Nor is a
  visitor whose browser was sent there by a page (another site's, or a tag or script of any page:
  `Sec-Fetch-Site: cross-site`, or a `Sec-Fetch-Dest` that is not `document`): an `<img>` pointing at the trap in
  an email or on someone else's page would otherwise shut out everyone who opened it. The same holds for the
  scanners' paths above.
- **Requests shaped like an attack.** A request whose path or query holds a way out of the folder (`../`, also
  encoded once or twice), a NUL, or a stock phrase of SQL, script or command injection (`union select`,
  `<script`, `${jndi:`, `xp_cmdshell` and a few more) is refused, and three of them shut the client out for 10
  minutes. This is not what keeps such requests from doing harm: queries are bound, pages escape what they show,
  and nothing here runs a shell. It tells a scanner from a visitor. The list is short on purpose, the admin and
  the key API are not checked (a page's source may hold any of it), and request bodies are not looked at.
- **Missing addresses.** A client that asks for more than 30 pages or stray files that are not there in a minute
  is shut out for 10 minutes: it is looking for what was left lying around. A page's own stylesheets, scripts
  and images are not counted (a page with broken images would shut its own visitor out), nor the content API or
  functions (an app asking for a record that is gone is no scanner).
- **Surge.** When visitors who never solved the challenge ask for more than 6,000 pages a minute between them,
  every such visitor is challenged for the next 5 minutes. A flood from many addresses, none of them over any
  limit of its own, then gets a page of a few hundred bytes that no database is asked for, instead of the site;
  a real visitor pays a fraction of a second once; search engines read on. A flood of clients that do run the
  script, or one large enough to fill the line, still has to be stopped upstream.
- **Who a client is.** An IPv4 address, or an IPv6 /64 (what one subscriber is given: counted by full address,
  every request could come as a new client). Behind a reverse proxy (`HC_TRUST_PROXY=1`, or a proxy on loopback)
  it is the last address of the last `X-Forwarded-For` line, the one the proxy wrote; anything there that is not
  an address is not believed.
- **The admin's own addresses.** `/admin`, the preview frames (`/_hc/preview/…`) and uploads look something up
  before they know who asks, so they are counted too, 12,000 a minute (a preview reloads a page and all its files
  after every change): over that, 429. They are never shut out and
  not on the block list, so the people who run the site keep their way in whatever else comes from their
  address. A session cookie or preview token is checked on a read-only database connection, and a request with
  none asks the database nothing, so guessing at them holds up nobody's writes.
- **Connections.** A request's head must arrive within 20 seconds and a TLS hello within 5. The 20 seconds start
  when the server begins to wait for a request, so a connection kept open that says nothing more is closed after
  them. Each piece of a request's body must arrive within 30 seconds of the one before and the whole body within
  10 minutes; past either the request fails and its connection closes. How long an answer goes on is not limited
  (a stream of changes stays open for its hour), but an answer whose client takes none of it for a minute is
  given up and its connection closed: asking and then not reading holds nothing for longer. One address may hold
  64 connections at once and begin 8 TLS greetings at once (the reverse proxy in front excepted), 1,024 TLS
  greetings may be under way, and 8,192 connections in all: past that a new one is closed at once rather than
  the process running out of file handles.
- **Sign-ups and members' files.** One address may make 10 accounts an hour, all addresses together 600; all
  members' files together may take 20 GB (each member 200 MB), so accounts made in bulk cannot fill the disk.
- **Block list.** Addresses on the block list get nothing from the site; the admin's own paths stay open to
  them, so an admin cannot be locked out. A builder with the whole environment adds and removes addresses on the
  operations page (an IPv6 address counts as its /64; 2,000 at most), each with who put it there. The list is
  kept in the database (`shield_blocked`) and travels with a backup. No tool can change it, so the assistant and
  API keys cannot.
- **Record.** What was stopped (time, reason, address, path, user agent) is kept for 7 days in the database
  (`shield_events`): one record a minute per client and reason, at most 60 a minute in all. A wrong admin
  password, or one try too many, is recorded the same way (`login`). The operations page shows the newest, and
  the addresses stopped most in the last day.
- **The operations page** (`/admin/ops`, builders with the whole environment; everyone else gets the same 404 as
  for a page that is not there). It shows the server (requests, response times, failures, memory, disk,
  connections), each surface's share, and what the shield stopped, read again every few seconds. Its counts are
  kept in memory in rings of fixed size and decide nothing. Everything it shows from a request (a path, what a
  client calls itself) is written into the page as text, never as markup.
- **Refusals.** On the API (`/api/…`, `/mcp`) and on functions (`…/_fn/…`) a refusal is JSON,
  `{"ok": false, "error": …}`, with the same status (and `Retry-After` on a 429); elsewhere it is plain text, and
  the challenge is a page.
- **Addresses kept.** One small entry for each address seen in the last hour, at most 200,000. When the table is
  full, addresses not seen in the last minute are forgotten, then every address that is not shut out (their counts
  start again). A new address is never let through uncounted.
- **Page cache.** Rendered pages are kept in memory by address and query string, so one page can be asked for
  under endless addresses. The cache holds at most 5,000 pages and 64 MB; past either, the oldest go. A page
  over 4 MB is not kept. An address with no page is kept too (its 404 page), so a dead link asked for again and
  again is drawn once; a file that is not there (`/x.png`, `/backup.zip`) gets a few bytes of plain text and is
  not kept at all.

The admin, the preview frames and uploaded files are outside these counts: sessions, the login limit and preview
tokens guard them.

What this does not do. A flood from thousands of addresses has to be stopped before it reaches this program, by the
host or a CDN. A crawler that drives real browsers through many addresses gets through, slower and at a cost. A
crawler can claim to be a search engine: it then passes the crawler rules but not the rate limit. Behind a reverse
proxy on another machine, set `HC_TRUST_PROXY=1`, or every visitor looks like the proxy.

## Server functions

A site file under `_fn/` is code the server runs. What keeps it in its box:

- **It gets in the same way as everything else.** A function is a draft until a person publishes it, shows in the
  publish review, and can be restored. The chat publishes only with a person's consent (see The chat assistant).
- **The engine.** QuickJS, on a thread of its own, with no file, network, process or timer API. The only thing a
  script can do to the outside is ask the server, by message, for one of a fixed list of things: to read or write
  records, to send a notification to the destinations a builder set (below), to send a request to a service a
  builder registered (Outside services, below), or one of the `crypto` helpers.
- **`crypto` is five helpers and nothing else:** `randomUUID()` and `random(n)` (1 to 64 bytes, as hex) from the
  operating system's generator, `sha256(text)`, `hmac(key, text)` (HMAC-SHA256, as hex) and `equal(a, b)`, which
  compares two strings in time that does not tell where they differ. They take text only; the server holds no key
  behind them. `Math.random` is the engine's own and can be predicted: it is not for codes or tokens.
- **Imports.** A function file may import other site files under a `_fn` folder (of any surface, so surfaces can
  share code), by a relative path with its extension, and nothing else: no package name, no URL, no file outside
  a `_fn` folder. The server reads them from the database before the run (the drafts for a trial run, what is
  published for a live one) and hands them to the engine, which has no loader of its own: an `import()` of
  anything that was not handed over finds nothing. One function brings in at most 30 files and 1 MB of source, and
  reading them counts against its 500 ms. A file whose name, or a folder between `_fn` and it, starts with `_`
  (`_fn/_lib.js`) is a module: it has no address and no request runs it. A function file whose import is missing
  from the drafts is refused when it is written, and a publish that would leave a live function without a live
  import is stopped.
- **What it sees of a request.** The method, path and query; the body, parsed and as the text that arrived (so a
  signature over the raw bytes can be checked); the logged-in member; the visitor's address as the protection
  above reads it; and the request headers without `Cookie`, `Authorization`, `Proxy-Authorization`, `Forwarded`,
  `X-Real-IP` and `X-Forwarded-*`. A script therefore cannot read, log or hand on a member's session or an API
  key. Every other header is shown as it was sent.
- **Limits.** 500 ms of wall time, from when the run has the writer, not counting the time it waits for an
  outside service (an interrupt stops loops and runaway regular expressions, and a statement a data call runs that
  is still going then is stopped), 32 MB of memory,
  a 512 KB stack, 200 data calls, a 64 KB request body, a 1 MB answer. A `crypto` call is not a data call: the
  500 ms bound how many there can be. `db.create` given a list writes up to 500 records in one data call, all of
  them or none.
- **One run is one transaction.** An exception, a cut-off, or an answer of 400 and up rolls back everything the run
  wrote. A trial run (`run_function`, `try_requests`, or a page in the admin's preview) always rolls back:
  the several requests of a `try_requests` share one throwaway copy of the system's data so that a later one
  sees what an earlier one wrote, and the whole of it is undone when the last has answered. A trial sends no
  signal to a visitor's stream or socket and keeps no file.
- **Live updates in the preview stay in the preview.** A stream or a socket the page in the preview's frame opens
  is answered under the preview's own address (`/_hc/preview/<token>/…`), by the drafted route: the token is what
  lets it in (a sandboxed frame names no origin), for the admin it was made for and the system and surfaces they
  reach. What it hears is what trial runs asked from a preview's frame signal, on a channel of its own: a kept
  run's signals do not reach it, a trial's reach no visitor, and a trial the assistant or a key runs
  (`run_function`, `try_requests`) reaches nobody. A message on such a socket is a trial run like any other.
- **Its writes are ordinary writes.** Field checks, unique values, relations and cleaned rich text apply, and each
  write is in history under `fn:<file>`.
- **Its source is never served**, on the live site or in the preview, and a static export leaves it out.
- **A visitor never sees its errors.** They get a generic message; the script's own words go to the log.
- Requests to a function pass the protection above and the origin check like any other write. A function inside a
  members-only surface is behind that surface's door. A call from another service (a webhook) names no origin and
  is let in like any client that is not a browser: a function that takes one has to check its signature itself,
  with `req.raw`, `crypto.hmac` and `crypto.equal`.
- **Timers.** The environment can call a function by itself, every so many minutes or daily at a time of day
  (`set_timer`; 20 at most). A timer is a draft until a person publishes it, and so is the function it calls: the
  chat can set one, not put it live. What runs is the published function, with no member, no request and no
  surface's door in the way: it is the environment calling. It may be a module, which no request can reach. Each
  run has the same limits and is one transaction like any other; a function that answers `again: true` is run
  again at once, at most 20 times in one round (rounds are 30 seconds apart) and goes on in the next. Timers run
  one after another, never two at once. A run that failed is in the function log, and the Environment page says
  so. After the server was down a timer that was due runs once: missed runs are not replayed. A publish that would
  leave a live timer without a live function to call is stopped.

What a function is trusted with: all of the environment's data, and the attributes of every member
(`members.get`, `members.set`), the ones rules and the doors of 端 read, so a function can let a member in where
they were not. Who a member is (email, name, password) it cannot change, nor whether they may log in. It is
not bound by a collection's access rules, because it is where access logic too involved for a rule is written. Read a function before publishing it as you
would read any code that can change your data.

A slow function slows whatever else writes, and nothing that only reads. One database connection does all the
writing. A function holds it for its whole run, and every other request that may write waits behind it, in one
line: another function call (a GET to a function too, since nothing says it only reads), a form or API submission,
a login, the admin and its preview, a tool call, a publish, a timer. So the 500 ms bounds one run, not how long
another write waits: that is as long as the runs ahead of it. Sixteen visitors each calling a 450 ms function in a
loop wait about 7 s for each other. The rate limit above (240 requests a minute for each address) does not prevent
that. What one address can do to the line is bounded: it has one run at the writer at a time, and its other runs
that write wait in a line of their own, holding nothing, so a burst from one client queues behind itself and
other addresses' writes get in between. Runs that only read are not held to this. Keep functions short, and read a function's running time (`run_function` reports `ms`) before publishing it.
A timer's job that asks to go on holds the writer for one run at a time, and other writes get in between.
A SQLite data folder has one server: a second one started on it stops.

What only reads does not stand in that line: the site's pages and files, the content API's GETs, search and
`/api/v1/members/me` are answered on read-only connections of their own (one for each core, eight at most;
`HC_READERS`). Each sees the database as it was when its request began, with everything committed before then,
and does not wait for a function or a publish to finish. Measured on SQLite, with one visitor calling a 450 ms
function twice a second: other visitors' pages took 0.2 ms at the median and 0.4 ms at the 99th percentile, and
the same with sixteen such visitors. (With one connection for everything, as it was and as `HC_READERS=0` still
makes it: 0.4 s and 1.3 s with one, 7 s and 13 s with sixteen.)

A read still waits in two cases: for a free reader, when more reads are in progress than there are readers,
and for the writer, where there are no readers (`HC_READERS=0`, or a database kept in memory).

## A system's back end: routes, streams, sockets

A system's back end (`_server/`: its routes, their functions, its migrations) is site files like any other: a
draft until a person publishes it. What its routes add to the above:

- **A longer run, where a route says so.** A route may give its function up to 30 seconds instead of half a second
  (`time_ms`). It is the same box with a later deadline; a run that writes holds that system's writer for as long,
  so its other writes wait. Whoever publishes the route decides that.
- **Streams and sockets are counted together** (per client and in all, as the content API's streams) and each ends
  after an hour. What a function signals goes to everyone who has the address open, so it carries nothing secret,
  unless it names members (`signal(…, { to })`): then only connections that are theirs get it. A connection is a
  member's when it carries their session token: the harness's cookie or `Authorization: Bearer`, a cookie of the
  system's own naming, or `?token=` / `?access_token=` in the address (a browser's `EventSource` and `WebSocket`
  send no header). A token in an address ends up in logs: a front end that can use a cookie should.
- **A socket** is refused to a page of another site (the browser's `Origin` must be the site's own), takes
  messages of 64 KB at most and 20 a second from one connection (more ends it), and runs its function for each
  message through the same door as any request to it, in the same box, one run and one transaction each. What
  the function returns goes to the sender alone.
- **Another server's address in the front end** (`hosts` in `_server/server.json`) changes only what is sent to
  browsers: scripts go out with that address cut from the strings that begin with it, so the page asks this
  system. Nothing is asked of the other server, nothing stored is changed, and only an origin the system's own
  published settings name is treated so.
- **An address a release adds must be described** (`_server/interface.md`), or the release is stopped: the
  description is what leaves with a system taken out. A release whose migrations cannot be applied to the data as
  it is is stopped too, with nothing changed; one whose migrations would delete data is never published on an
  agreement made beforehand, only on a person's yes to a card that says what would go.
- **What a front end asks while it runs in the preview is kept** (`/_hc/preview/<token>/_hc/asked`): the
  preview's own script reports each call a page makes (its method and address, nothing it sends or receives),
  and the system's checks hold its drafted back end against them. Only a preview token takes a report, so only
  an admin's own browsing writes any; what is reported comes from the front end's own page all the same, so it
  is taken for what a front end's files are: addresses to check, at most 400 a system, each cut to 500
  characters, kept in memory and never run or fetched. The assistant reads them as it reads the front end's
  files.
- **Taken out** (`take-out`), a system carries its own tables and rows, its collections, its people with their
  password hashes, its front end, its functions' code and the description, into a folder only its owner may open: no
  key or secret, no session, nothing of the ledger, and not the harness's record of which migrations were applied.

## Outside services (外部服务)

A function may call another company's API (a payment, a text message, a map, a model) only through a service a
builder registered in **Settings → Outside services**. What keeps the keys and the network safe:

- **Only a builder registers one**, in the admin's settings. There is no tool for it: the chat and API keys can
  list services (`list_services`: name, address, how the key goes on, whether there is a key, a private key, a
  public key), never add, change or read one.
- **A draft reaches nothing outside.** A trial run (`run_function`, which a read key and the chat may call, and a
  page in the admin's preview) checks the service, the path and the options and sends nothing: `services.call`
  answers `{status: 0, trial: true}`, and `services.hmac` and `services.sign` give a stand-in that signs nothing.
  Only a function a person published calls a service or signs with its key.
- **A key is written once and never read back.** The API key, the password for Basic and the private key a service
  signs with are encrypted (AES-256-GCM) with the server's own key before they are stored, each bound to its
  service and field, so a copy of the database or a backup alone does not give them away. The server's key is
  `HC_SECRET_KEY`, or `secret.key` in the data folder (`0600`), made the first time; it is not in backups. The
  settings page, the chat, the log and the scripts never get a key: to change one, type a new one. Moving a
  service to another host needs its key typed again, so a key kept from before only goes where it went before.
  The key is sealed to that host as well as to its service: a row whose address was changed any other way (a
  backup edited by hand, then restored) does not open, and sends nothing. Keys sealed by a version before this
  are sealed again when the server starts; after a restore, such a key is kept only by a service that was here
  before the restore, going to the same host, and any other must be typed again.
- **The server puts the key on.** A script names the service and a path; the request goes to the registered
  address with the path under it (`..` and other hosts are refused), the key added as registered and over any
  header or address parameter of that name the script set. Hosts, lengths and connection headers are the
  server's. Where the answer repeats the key (an echo, an error quoting the request), as typed, as encoded in an
  address or with its slashes escaped, it is replaced by `***` before the script sees it.
- **No proxy.** A request goes to the address that was checked, never through `HTTPS_PROXY`, which would look the
  name up again.
- **Never into the private network.** As for notifications: the name is resolved, every address must be public
  (an IPv6 address that carries an IPv4 one, NAT64, 6to4 or the old compatible form, by the IPv4 one inside;
  Teredo not at all), the connection goes to the address checked, redirects are not followed;
  `HC_FETCH_ALLOW_PRIVATE=1` lifts it.
  Only `https` addresses can be registered (or `http` with that switch).
- **Bounded.** 10 seconds and 1 MB of answer for a request, 256 KB of body and 32 KB of address and headers sent,
  5 requests a run; each one is in the function's log with its status and time. A run waiting for a service holds
  a read-only connection, so at most half of them (one at least) wait at once: a call beyond that fails at once as
  busy, and pages keep the rest. With no read-only connections (`HC_READERS=0`) the run waits on the one
  connection, and everything waits with it.
- **Nobody's writes wait for it.** A run waits for a service on a read-only connection: one that has called a
  service moves to the writer at its first write and goes on there, and after it has written it cannot call a
  service. A run at the writer that asks for one before writing (a function known to write, a timer) is stopped
  having done nothing and run again on a reader; one that has called a service is never run again, so a service
  is not asked twice. The time a run waits for a service, or for the writer after one, is not on its 500 ms. What
  a run read before a service answered may have changed by the time it writes: read again after the call what the
  write depends on. A restore closes the read-only connections before it takes the writer, so a run between its
  call and its first write finishes first.
- **Signing stays on the server.** `services.hmac` (SHA-256, SHA-1 or SHA-512, with a key prefix, suffix or chain
  of derivations), `services.sign` (RSA PKCS#1 v1.5 or PSS with SHA-256/384/512, keys of 2048 bits and more) and
  `services.verify` (against the platform's public key or certificate, stored as given since it is public) take
  text and give a signature or `true`/`false`; no key comes out. What a function signs is its code's choice, and a
  signature (or a key derived with `chain`) is as good as the key for what it covers: read what a function signs,
  and who it hands the signature to, before publishing it.

## Files on disk

On Unix, what holds the site's data is the owner's alone: the data directory is created `0700`; the database, its
WAL files and every backup archive `0600`; the uploads, thumbnails and backups folders `0700`. A database made by
an older version is tightened to `0600` whenever the server or a command opens it. `secret.key`, the key outside
services' keys and the other saved secrets are encrypted with, is `0600`. A data directory or uploads
folder that already exists keeps the mode it has: run `chmod 700` on the data directory if other people have
accounts on the machine. Other systems are left to their defaults.

## The database (SQLite)

The environment is on one database, the SQLite file in the data folder.

- **Nothing a request carries becomes SQL.** Values are bound. A name cannot be bound, so the few that are written into a statement (a
  collection, a field, the collection a relation points at, a language's code) are checked twice: when they are
  saved (lowercase letters, digits and `_`), and again each time a definition or the languages are read from the
  database, so one that got there some other way (a restored backup, a file changed by hand) is not read at all.
  A filter or a sort can name only a field its collection declares, and an access rule is compiled, with its
  words bound.
- **Whoever can read the database can read everything in it**: content, drafts, password
  hashes. Except the secrets the settings save: outside services' keys, the chat model's key, the web search's
  key, and where notifications go with their signing secrets are encrypted with the server's own key
  (`HC_SECRET_KEY`, or `secret.key` in the data folder, which is in no backup), each in a column of its own. One
  that an older version stored is read as it is, and is encrypted the next time it is saved. A database moved to
  another server without that key keeps these settings but not the secrets: each says it has to be entered again.
  That is also true of the copies: a backup zip, the
  `backups/` folder a restore writes to.
- **A restore brings back no login.** A backup is the whole database, sessions included; after a restore every
  admin and member session, known browser, preview link and chat-app connection is gone, so one that was ended since the backup stays
  ended, and whoever restored logs in again. Admins and API keys are as they were in the backup: a key revoked
  since, or an admin removed since, is back, and is yours to revoke or remove again.

## Notifications (webhooks)

A builder can have the server send a message to a group robot or push service (Feishu, WeCom, DingTalk, Slack,
Discord, Telegram, Teams, Google Chat, Bark, ntfy, ServerChan, PushPlus), or to an address of their own, when
something happens. What keeps that from being turned against the server or the group:

- **Only a builder adds a destination**, in the admin's settings. There is no tool for it: the chat and API keys
  cannot point messages anywhere. A function's `notify()` only reaches the destinations a builder set.
- **Never into the private network.** Before each send the name is resolved, every address it has must be public,
  and the connection goes to the address that was checked. Redirects are not followed. `HC_FETCH_ALLOW_PRIVATE=1`
  lifts this for a deployment that must reach its own network.
- **The address is a secret** (whoever has it can write into the group). Once saved it is never shown again, only
  its host, and an error never repeats it. Editors do not see destinations at all. It is stored encrypted with
  the server's own key, as is the signing secret (see The database): a copy of the database or a backup alone
  gives neither away.
- **A visitor cannot mention the whole group.** `<` is taken out of every message's text, so a form field cannot
  carry a robot's mention markup, and Discord, which reads `@everyone` out of plain text, is told to mention nobody. An address of your own gets the untouched values in `data`.
- **Signed.** With a secret, Feishu's and DingTalk's own signature checks are used; an address of your own gets
  `HMAC-SHA256(secret, "<timestamp>.<body>")` and the timestamp, so an old request does not pass for a new one.
- **Bounded.** One message a round (3 seconds) for each destination, at most 100 waiting for one; more are not
  written down. A flood of form posts is a trickle in the group.
- **Tied to what it tells of.** A message is written in the same transaction as the event: a submission that was
  refused, a publish that failed, or a function run that was rolled back tells nobody.

## Uploaded pictures

A JPEG, PNG or WebP that carries EXIF (a phone's photo: where and when it was taken, the device) is stored without
it, upright, so a published photo does not give away a location. The copy a chat attachment sends to the model
provider is made the same way, at 1568 pixels at most. Any other file attached in the chat is not stored: it is
read in memory, within limits (10 files and 30 MB a message, 20 MB a file; nothing is unpacked onto disk, and an
archive is inflated only as far as the text asked of it), and what goes to the model provider is the text read
out of it, cut to 20,000 characters a file, or the PDF itself where the provider reads PDFs. A PNG that is kept byte for byte (small, or see-through) keeps
its text chunks. Files uploaded before this was added are as they were.

A decoded picture takes tens to hundreds of megabytes whatever its file weighs, so at most two are open at once:
uploads and thumbnails asked for together wait in a line, and a thumbnail many ask for at once is made once.

## Wrapped projects

A project that already exists can be brought into a surface whole (`wrap_project`, or the upload on the
Environment page; builders only). What that does and does not let in:

- **In the chat the model names a zip, it never holds one.** A zip an admin attaches is kept by the conversation
  (the newest four, 60 MB together, gone with the conversation); the model reads a listing of it and is given
  `wrap_project` and `upload_site_bundle` with an `attachment` name in place of the bytes. The tool gets the file
  the admin sent, so what comes in is what they attached, not what a model wrote from reading it. An attachment
  is still text from outside: an admin's "publish when done" given beforehand becomes a request they press.

- **Nothing of the project runs on the server.** Its files are stored as site files and served to browsers. Its
  own server code is left out and listed, and so is every script, data file and note no page reaches (a
  server.js or package.json beside the pages); what it did is rebuilt as server functions, which a person publishes.
- **Every file passes the same checks as a single write** (path, type, size, templates parse, scripts parse). A
  text file may be up to 5 MB here instead of 1 MB, since built scripts are large. Dot files and `node_modules`
  are never read, so a `.env` in the archive is not stored. One archive unpacks to 50 MB at most.
- **The site's policy is not loosened for it.** Script written into a page is moved into a file rather than
  allowed inline; scripts, styles, frames and requests to other sites stay blocked, and the check (`check_end`)
  names each one instead.
- **Calls to its old back end** are pointed at `/<surface>/_fn/…`. Nothing answers there until a function is
  written and published. A function answers its own address and the addresses below it (`_fn/api.js` answers
  `/_fn/api/todos/12`), never its source.
- It is a draft like everything else, behind the surface's door, and under the same protection.

In the draft preview, a page of a surface that routes itself (it holds a `200.html`) has its frame's address
moved to the one it will have when live, so its router finds its pages. This happens inside the same sandbox,
on the same opaque origin, and its requests are still kept under the preview.

## Draft preview

The live site always serves published content to everyone, whatever cookies or headers a request carries.

Drafts are rendered only under `/_hc/preview/<token>/…` on the admin's address:
- The token is random, bound to one admin session, dies at logout, expires after an hour without use, and lives at
  most 8 hours whatever happens.
- The workbench frames the preview in a sandbox without `allow-same-origin`. Every preview response also carries a
  `sandbox` CSP, so draft scripts run on an opaque origin and cannot reach the admin, even when the preview is opened in
  its own tab.

## The preview's canvas (hand edits)

What an admin changes by pointing at the page is sent by the admin page, never by the preview:
- The preview frame only reports (which element was clicked, where a drag ended). It shares its page with the
  site's own scripts and is trusted with nothing: each edit is a request from the admin page with its CSRF token,
  from an account that may change pages, and the server checks all of it again. The element must exist in the
  file's draft, and a tag name sent along must still be the one there.
- A style is one of a fixed list of properties, each with a fixed range: lengths and angles within bounds, colours as
  hex, a typeface from a short list of stacks, a shadow from four presets, a gradient made of two to four hex colours
  and an angle (never a `url()`), a filter made of named functions with numbers in range. Nothing else reaches the
  page's stylesheet, in the preview or once published.
- What the pen adds is fixed markup, one piece per kind. The exception is the code tool: markup written by the
  admin goes into the page's file as it was written. That is the writing of a site file, so it needs the same right
  (an editor, who writes content only, is refused), it is kept as a draft, and it is checked with the page when the
  page is published. It is never offered inside a record's rich text, which is cleaned as any rich text is.
- A picture put on a page is one of this system's own stored uploads: one sent now (checked by its content and
  stored as every upload is) or one already in the library, named by its address and looked up there. Cropping and
  adjusting happen in the admin's browser; the result is sent as a new upload and checked like any other.
- An image's description is plain text, escaped, with no template marks. An image or a link whose address comes
  from data is not changed from the canvas.
