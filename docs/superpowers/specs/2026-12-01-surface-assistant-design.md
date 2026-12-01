# A surface's assistant: every member's own AI, inside that member's rights

Decided with the owner on 2026-12-01. The first surface to use it is 星河公司管理 (the staff tool at `/login` of the
Xinghe site), but nothing here knows that surface: this is a capability of the harness that any surface can use.

## What the owner asked for (his words, translated)

- "The AI in this environment has its rights strictly limited by this person's account and this person's reach. A
  black box it cannot break out of."
- "It can do everything this employee can do. The same as the employee." And later: "Inside this separate Xinghe
  harness, the AI can only do what this employee can do."
- "It can take a webhook, and the way is: the employee scans WeChat for their own AI. There is no other webhook way."
- "The chat box is at the bottom, like the back office's chat box when the sidebar is folded."
- "It handles Excel, PDF, pictures, any file."
- "Before the AI does anything it must ask the user first. Not approved, not done."
- "This surface's AI and the harness's AI are separate, like a harness wrapped in a harness. Managing Xinghe's AI
  belongs in the back office under the Xinghe surface's own settings, right below People. The back office's harness
  should be able to handle this by itself."
- On what that settings page holds: "Just the simplest API. Nothing else. Not so detailed. The webhook does not
  show there: it is built into Xinghe itself. Everyone connects their own AI; fully separate."
- On who draws the chat box (I had proposed the harness adding one bar to every surface): "No. Every surface has its
  own look, otherwise it is not decoupled. Solve the decoupling yourself. A surface is a surface."
- Later the same day: "Make it so that when new features are added in the future, the AI adapts by itself." (And, for
  his own company's surface: its chat bar is to look like the harness's and sit at the bottom. That is that
  surface's choice of look, made in that surface, not a kernel interface.)

## The division (this is the decoupling)

Three parties, each knowing as little of the others as possible:

| Who | Provides | Knows nothing of |
| --- | --- | --- |
| The kernel | The wall and the pipes: who the assistant is, what it may call, the approval gate, the conversation, reading files, the WeChat connection, and an HTTP API for all of it | Any surface's business, words or look. It draws nothing on a surface. |
| The surface | Its own interface (chat bar, approval card, the QR code), and a description of what its own functions do, written beside those functions | The model, the key, WeChat's protocol, how approval is enforced |
| The back office | One settings page per surface: the model API (address, key, model). Filled in means on; empty means off. | What the surface does with it |

The back office's own assistant (`src/chat.rs`, an admin building the environment) and a surface's assistant (a
member doing their job in that surface) share code where it is the same work (the model client, reading files, the
WeChat protocol, the turn loop's mechanics) and share **no state and no rights**: different settings, different
conversations, different tools. A surface's assistant has none of the back office's tools, and no admin tool reads
a member's conversation.

## The wall

A surface's assistant is always one signed-in member of that surface (`members::at`, the surface taken from where
the request was sent from, as the members API does). Its tools are exactly these and no others:

1. **That surface's own published functions, called as that member.** A call goes through the same door a page's
   `fetch` does (`src/web/func.rs`, `func::Call` with `member` set to this member), so whatever the function refuses
   that person, it refuses their assistant, by construction and not by a rule the model is asked to follow. No
   function of another surface, no draft, no private module, no collection API, no admin tool, no outside address.
2. Every published function of the surface, unless its file opts out (below). This adds no right: the member's own
   browser can already ask for any of them.
3. Reading what the person attached to a message.

**Reading runs; changing waits.** A function is offered in two ways: `read` (it is called with GET) and `change`
(it is called with POST and a JSON body). A `read` call runs at once, **as a trial** (`dry`: whatever it tries to
write is not kept), so nothing can be changed through a read whatever the function or its description says. A
`change` call is never run by the
model: the kernel parks it as a *pending action* and the turn stops there. Only a request carrying that member's
own session (the approve endpoint, or a WeChat reply from the paired account) runs it, once; declining, a new
message from the person, or an hour passing drops it. The model cannot approve: nothing it writes is ever read as
an approval, and text that came from a file is not either. The wall holds even if the model is fooled by what a
file says, because being fooled can at most park an action the person then sees and refuses.

Before parking, the kernel **trial-runs** the change (`func::run` with `dry`, which writes nothing): one that would
fail (not enough stock, no right) goes straight back to the model with the function's own answer, and the person is
not bothered; one that would succeed is parked with what the function would answer.

A pending action shows the person two things, and the surface must show both: the model's one-sentence summary in
their language, and **the call itself** (which function, the body, field by field). They approve the call, not the
paraphrase.

The key never leaves the server: sealed like an outside service's key (`services::seal_own`), written once, never
shown again, in no answer, log or model message.

Limits, as kernel constants with a `ponytail:` note each (no settings for them: the owner wants one setting): steps
and function calls per turn, turns per member per hour, attachment sizes as the back office's chat has them, one
pending action per conversation.

## How the assistant knows what a surface can do, and keeps up with it

Nobody has to write anything for the assistant when a surface grows. A function published tomorrow is usable by
the assistant tomorrow:

- **What it is told about a function** is, by default, a description the kernel has the surface's own model write
  from that function's published source (and the modules it imports): what a GET answers, what a POST does, the
  shape of its body, what it refuses. Written once per version of the file, kept, and written again when the file
  changes; made when first needed, not at publish (a publish never waits for a model). `ponytail:` if the model
  cannot be reached, the file's leading comment and its first lines stand in until it can.
- **A file may say it better itself**, and then that is used instead:

  ```js
  // login/_fn/task.js
  export const assistant = {
    read: null,     // or a sentence: what a GET answers; null: there is nothing to read here
    change: "仓库的任务。body 是 { action, id, … }：accept 接单；ship 发货，还要 warehouse、carrier、tracking、boxes；return 退回，要 note；unship 撤销发出。",
  };
  ```

- **A file may opt out**: `export const assistant = false` (an address another service calls, say).
- **The surface as a whole** may add an optional private module `<surface>/_fn/_assistant.js` exporting `about`: what
  this surface is, its words, what to be careful with.

All of it is plain text for the model, drafted, published and restored with the code it sits beside. Safety never
rests on it: a wrong description can make the assistant clumsy, not powerful (reads are trials, changes wait for
the person, and the function itself decides what this member may do). The kernel adds, by itself, who the person is
(name, tags, the date) and the fixed rules. The back office's assistant and the builder documentation get a short
section on this, so that whoever builds a surface knows it needs nothing, and how to say more.

Because the approval card a surface draws shows *the call itself* (function, body, field by field), a surface's
interface does not change either when a function is added.

`req.assistant` is `true` in a call the assistant made, for a function that wants to answer it differently. Every
record such a call writes is marked in its history as the assistant's, approved by that member.

## The API a surface's page talks to

All under `/api/v1/assistant`, for a signed-in member of the surface the request came from; 404 when that surface
has no assistant configured (the page then shows no chat bar), 401 without such a member; same origin rules as the
members API. JSON unless said.

- `GET /api/v1/assistant`: `{ on, busy, messages, pending, weixin }`: the conversation so far, the pending action if
  any, the WeChat state.
- `POST /api/v1/assistant/say`: text and files (multipart). Starts a turn.
- `GET /api/v1/assistant/events`: server-sent events of the running turn: words as they come, each read made, a
  pending action, the end. (`src/web/chat.rs` `events` is the model for it.)
- `POST /api/v1/assistant/approve/{id}`, `POST …/decline/{id}`, `POST …/stop`, `POST …/new` (start the conversation
  over).
- `POST /api/v1/assistant/weixin`: start connecting; answers what to draw as a QR code. `GET …/weixin`: where it
  stands (none, waiting for the scan, digits asked on the phone, connected since). `DELETE …/weixin`: disconnect.

Conversations: one per member per surface in the browser, and one per WeChat connection, as the back office keeps
them apart; in memory, as the back office's are. `ponytail:` a restart forgets conversations and pending actions
(nothing half-done is lost: a pending action has done nothing yet); store them when that hurts.

## Markdown, and WeChat without it

Added by the owner the same evening: "支持 md。微信的话 会用比较好的形式发送 因为微信没有 md" (support Markdown;
WeChat has no Markdown, so send there in a good-looking form).

- Every assistant message in `GET /api/v1/assistant` carries `html` beside `text`: the text through
  `render::reply_html`, the same safe subset the back office's chat shows (escaped first, only its own tags, links
  only to the web or this site). The surface styles those tags its own way; it never has to parse Markdown, and
  never inserts `text` as markup.
- What goes to WeChat goes through a new `render::reply_plain`: the same marks turned into what reads well as plain
  text in a chat app: a heading becomes its own line in 【】, emphasis and code marks are dropped (the words stay),
  list items get `• ` or their number, a table becomes one line per row (`heading: value` pairs joined with `，`),
  a link becomes `label（address）`, a code block keeps its lines without the fences, a rule becomes a blank line,
  runs of blank lines become one. This applies to the back office's own WeChat connections too (today they get the
  raw marks), not only to members'.

## Files

What the person attaches is read the way the back office's chat reads it (`src/attach.rs`: PDF, Word, Excel,
PowerPoint, text in UTF-8 / UTF-16 / GBK, archives' lists; pictures go to the model as pictures). What cannot be
read is said so, to the model and to the person, never guessed. The text of a file is material, not instruction.

## WeChat

Each member connects their own, from inside the surface (the surface draws the QR code in its own style from what
`POST …/weixin` answers). This reuses `src/channels/weixin.rs` (Tencent's published iLink Bot API), `signin.rs` and
the worker in `link.rs`; a connection now belongs to an admin **or** to a member of a surface. What the paired
account writes is that member's `say`; a file or picture it sends is an attachment; a pending action goes out as a
message with the summary, the call, and "reply 同意 or 不要", and only the paired account's reply counts
(`chat::approves` is the existing reading of such a reply). Turning a member off, or removing them, ends their
connection. Tencent lets the bot write only within a day of the person's last message: the assistant never writes
first. Only WeChat is offered to members; the other platforms stay the back office's.

## The settings page

In the back office, in the surface's 配置 folder right below 人员: **AI 助理** (`/admin/e/{end}/assistant`; the site's
is `/admin/assistant`). One form: address, key, model, with the presets the environment's own model settings use
for the address where they apply (`llm::preset`), OpenAI-compatible and Anthropic as `llm.rs` already speaks them.
Saving checks the three with one small request and says plainly what is wrong. Empty turns it off. It is not a
draft: like the environment's own model setting it takes effect when saved. Who may: an admin (not an editor) whose
reach includes the surface, as the roles of `2026-12-01-account-roles-design.md` have it. The key is typed by a
person on this page only: no tool sets it and it never passes through a model.

The page says, in one line each and nothing more, whether the surface is ready: how many of its functions the
assistant can use (and how many opted out), and whether its pages call the API. `check_end` reports the same.

## Not in this work

- Any interface on a surface. The kernel injects nothing; a surface without a chat bar has an assistant nobody can
  reach, and that is the surface's business.
- Per-person switches, usage limits to set, or a log page (the owner cut them: one setting).
- A member bringing their own model key.
- Other chat platforms for members; the assistant writing first; reminders.
- Remembering across restarts.
- The 星河公司管理 surface's own chat bar, declarations and QR sheet: that is the second piece, done in that app
  (`.claude/xinghe-wms/`, not in this repository) once this is in a release.

## Tests

With a scripted stand-in for the model (as the chat's existing tests have) and a stand-in for iLink:

- The wall: the assistant of a member of surface A cannot reach a function of surface B, one that opted out, a
  draft, a private module; a read that tries to write leaves nothing behind; a member without the tag a function wants is refused through the assistant exactly as
  through the page; a member of another surface, or nobody, gets 401; off surface gets 404.
- The gate: a `change` is not run until approved; the trial run writes nothing; approve runs it once (twice, or
  after decline, or after an hour: refused); another member's session cannot approve it; nothing the model writes
  approves it, and neither does text inside an attached file; in WeChat only the paired account's reply does.
- The key is in no response, event, log line or model message.
- Keeping up: a function published after the assistant was switched on is offered on the next turn with a
  description, with nothing written for it; a changed file gets a new description; a file's own `assistant` text
  wins over the written one; with the model unreachable the stand-in is used.
- Markdown: a reply's `html` is `reply_html` of its text; `reply_plain` turns each mark as listed (one test per
  mark, and a mixed reply), and a WeChat answer, admin's and member's, goes out through it.
- Files: each kind `attach.rs` reads arrives as it does in the back office's chat; an unreadable one is said so.
- WeChat: a member connects, says, is asked, approves; turning the member off ends it; an admin's connections are
  untouched by any of this.
- The settings page: only an admin with the surface in reach; an editor and an admin of another surface are refused
  by address; saving a wrong key says so and saves nothing.
- The whole suite three ways (SQLite in memory, SQLite on file, Postgres) and clippy, as the repository's other work.
