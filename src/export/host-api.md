# 函数的运行环境（HOST API）

这个系统的后端是一些 JavaScript 函数文件。在 harness 里，它们跑在内嵌的 QuickJS 引擎上，harness 给它们提供一组全局对象（`db`、`sql`、`members`、`signal`、`reply`……）和一套规矩（一次运行一个事务、时限、各种上限）。要在别的运行环境里跑这些文件（Node、Deno、你自己写的服务），那个环境就要照本文提供**同样的名字、参数、返回值、出错方式和规矩**，函数文件才能不改一行地跑起来。

本文用文件原来在站点里的路径称呼它们：`_server/_fn/…` 是系统后端的函数（由路由调用），`<端>/_fn/…`、`_fn/…` 是端和网站自己的函数。拿出来以后它们在 `back-end/` 里，路径不变：`_server/_fn/a.js` 是 `back-end/_server/_fn/a.js`，`_fn/a.js` 是 `back-end/_fn/a.js`，`<端>/_fn/a.js` 是 `back-end/<端>/_fn/a.js`；后端文件夹里的说明文件也一样（`back-end/_server/routes.json`、`back-end/_server/server.json`、`back-end/_server/migrations/`）。所以函数之间的 `import` 照原来的相对路径就能找到。文中的数字都是 harness 拿出来时的设定。

几个词：

- **系统**：拿出来的整个东西。
- **端**：系统里的一个前端，站点里的一个顶层文件夹，有自己的门（谁能进）和自己用的账号。见 `INTERFACE.md`。
- **集合**：harness 管的内容数据，在 `data/collections/`。函数用 `db.*` 读写。内容放在系统自己数据库里的系统，集合也是 `data/app.db` 里的表（一个集合一张，一个字段一列），`sql` 也读写得到。
- **系统自己的数据表**：系统自己的数据库（`data/app.db`，或原来服务器环境变量指定的数据库），表的结构在 `back-end/_server/migrations/`。函数用 `sql(…)` 读写。
- **会员**：系统的账号，在 `data/people.json`。函数用 `members.*` 管。
- **一次运行**：为一个请求（或一次定时任务、一条 WebSocket 消息……）把一个函数从头跑一遍。

---

## 1. 函数文件、路由和请求

### 1.1 函数文件长什么样

- 函数文件在名叫 `_fn` 的文件夹里（站点根下，或任何文件夹下），扩展名是 `.js`、`.mjs` 或 `.ts`。`.ts` 先去掉类型、转成 JavaScript 再跑。
- 每个文件是一个 ES 模块，**默认导出一个函数**，参数是这次的请求 `req`：

  ```js
  import { price } from "./_lib.js";

  export default function (req) {
    const id = db.create("orders", { item: req.body.item, price: price(req.body.item) });
    signal("orders", { id });
    return { id };
  }
  ```

  默认导出不是函数时，运行失败。函数可以是 `async` 的、可以返回 Promise：运行等它完成。返回一个永远不会完成的 Promise，运行失败。
- **模块**：文件自己的名字，或者从 `_fn` 到它之间的某个文件夹的名字，以 `_` 开头（`_fn/_lib.js`、`shop/_fn/_shared/money.js`）。模块没有网址，只给别的函数文件 import，或者由定时任务、等待、AI 助理调用（第 3.8 节）。
- 运行环境里只有语言本身（QuickJS 支持的 ECMAScript）和第 2 节的全局对象。**没有**文件、网络、进程和定时器：没有 `setTimeout`、`fetch`、`require`、`process`。全局的 `crypto` 是第 2.7 节的那个，不是 Web Crypto。`db`、`sql`、`members`、`files`、`crypto`、`qr`、`services`、`waits`、`ai`、`secrets`、`console` 这几个对象被冻结（`Object.freeze`），不能改。

#### import 的规矩

- 只有写在文件开头的静态 `import … from "…"` 和 `export … from "…"`。运行时的 `import(…)` 不行。
- 说明符必须以 `./` 或 `../` 开头，写出扩展名（`.js`、`.mjs`、`.ts`），指向的文件也必须在某个 `_fn` 文件夹里。npm 包、网址、`_fn` 以外的文件都不能 import。
- 不能绕成一圈（A import B，B 又 import A）。
- import 的名字，对方必须导出，否则函数装不起来。
- 一个函数直接、间接 import 的文件（不算它自己）最多 {{func::MAX_MODULES}} 个、合起来 {{func::MAX_MODULE_BYTES}} 字节源码（转成 JavaScript 以后算）。

### 1.2 一个请求怎么找到函数

请求先找**路由**，再找**函数自己的网址**。两个都对不上的，不归函数管（是页面、文件，或者 404）。

#### 路由：`_server/routes.json`

一个 JSON 列表，最多 {{appdata::MAX_ROUTES}} 条，每条一个对象：

| 键 | 意思 |
|---|---|
| `method` | `GET`、`POST`、`PUT`、`PATCH`、`DELETE`、`OPTIONS`、`HEAD`，或 `*`（任何方法）。不写是 `GET`，不分大小写。 |
| `path` | 以 `/` 开头的地址模式。一段 `:名字` 是参数，进 `req.params.名字`；最后一段写 `*` 时，接住后面所有的段，进 `req.params["*"]`。第一段不能是 `admin`、`_hc`、`mcp`、`_server`。 |
| `fn` | 运行的函数 `_server/_fn/<fn>.js`（或 `.mjs`、`.ts`），只写名字、不带扩展名（写了 `.js` 也会去掉），可以带子文件夹（`"admin/list"`），不能有 `..`，不能以 `/` 开头。 |
| `time_ms` | 可选：这条路由的函数一次最多跑多少毫秒，1 到 {{appdata::MAX_TIME_MS}} 的整数（第 3.2 节）。 |
| `stream` | 写了它就是事件流路由，见第 4.1 节。 |
| `socket` | 写了它就是 WebSocket 路由，见第 4.2 节。 |
| `socketio` | 写了它就是 Socket.IO 路由，见第 4.4 节。 |

**匹配的办法**：

1. 请求地址的第一段是 `admin`、`_hc`、`mcp`、`_server` 的，不匹配任何路由。
2. 地址和模式都按 `/` 切成段，空的段去掉（所以结尾的 `/`、连着的 `//` 不算数）。
3. 按文件里的顺序看，**第一条**方法对得上、模式也对得上的路由胜出。方法对得上：路由是 `*`；或者同名；或者请求是 `HEAD`、路由是 `GET`。
4. 模式对得上：段数相同；普通的段逐字相同（区分大小写，不解码）；`:名字` 的段接住任意一段，百分号解码后放进 `req.params`；最后一段是 `*` 时，接住剩下的所有段（可以一段也没有），用 `/` 连起来，**不解码**，放进 `req.params["*"]`。

路由**没有**端的门：要不要登录，由函数自己看 `req.member` 决定。

`_server/` 下面的任何文件（包括 `_server/_fn/` 里的函数）都**不能**用它自己的网址访问（回答 404），只能经过路由。

#### 函数自己的网址

- `<文件夹>/_fn/<名字>.js` 的网址是 `/<文件夹>/_fn/<名字>`，不带扩展名：`_fn/add.js` 是 `/_fn/add`，`teacher/_fn/grade.ts` 是 `/teacher/_fn/grade`。
- 找文件时，先找网址本身对应的文件（依次试 `.js`、`.mjs`、`.ts`）；没有就往上一层找，最多看 {{func::MAX_DEPTH}} 层，到 `_fn` 文件夹为止。`/_fn/api/todos/12` 依次找 `_fn/api/todos/12`、`_fn/api/todos`、`_fn/api`；找到的函数从 `req.path` 读出其余的部分。
- 最后一段里带 `.` 的网址永远不是函数（源码不会当成网址发出去）。模块没有网址。
- 任何方法都运行同一个函数，`req.method` 说是哪个。
- **端的门**：函数在一个不是谁都能进的端的文件夹里时，没登录的请求回答 401 `{"error":"请先登录。"}`，账号不让进的回答 403 `{"error":"你的账号不能用这个功能。"}`，函数都不运行。谁能进哪个端，见 `INTERFACE.md`。
- 地址在某个 `_fn` 下面、却找不到函数：404 `{"error":"没有这个功能。"}`。

### 1.3 `req`：请求

| 字段 | 内容 |
|---|---|
| `req.method` | 大写的 HTTP 方法。环境自己调用时是 `"TIMER"`（定时任务）、`"WAIT"`（等待有了回答）、`"ASSISTANT"`（AI 助理说完了）；WebSocket 收到消息、Socket.IO 收到事件时是 `"MESSAGE"`。 |
| `req.path` | 经函数自己的网址调用时，是请求的地址（路径部分）。**经路由调用时，是函数的地址 `/_server/_fn/<fn>`，不是请求的地址**；请求地址里的参数在 `req.params`。环境自己调用时，是被调用的函数的地址。 |
| `req.query` | 网址参数 `{ 名字: 文字 }`，已解码；同名的取最后一个。 |
| `req.params` | 路由模式从地址里取出的参数（第 1.2 节）。不是经路由调用时是 `{}`。 |
| `req.body` | 按 `Content-Type` 读好的请求体：`application/x-www-form-urlencoded` 是 `{ 字段: 文字 }`；类型里含 `json`，或者没有 `Content-Type`，是解析后的 JSON（解析不了是 `null`）；`multipart/form-data` 是文字字段 `{ 字段: 文字 }`（文件在 `req.files`）；其他类型是字符串。请求体是空的、或不是 UTF-8 时是 `null`。 |
| `req.raw` | 请求体原样的文字（别的服务签名的就是它）。不是 UTF-8、或者是 multipart 时是 `""`。 |
| `req.bytes()` | 请求体原样的字节，一个 `Uint8Array`。每调一次算一次数据调用。 |
| `req.files` | multipart 请求里的文件：`[{ field, name, type, size, handle }]`。`field` 是表单字段名，`name` 是文件名，`type` 是发来的类型（没有时是 `application/octet-stream`），`size` 是字节数，`handle` 是它在列表里的序号。用 `files.text`、`files.save` 读（第 2.6 节）。没有文件时是 `[]`。 |
| `req.headers` | 请求头 `{ 名字: 文字 }`，名字小写；同名的几个用 `", "` 连起来；空值的不给。带 harness API key 的 `Authorization: Bearer hc_…` 不给；`cookie` 头里去掉了 harness 自己的 cookie。 |
| `req.cookies` | `{ 名字: 值 }`，值去掉两边的引号。harness 自己的 cookie 不给：名字以 `hc_` 或 `hc-` 开头的（不分大小写，带 `__Host-`、`__Secure-` 前缀的也算）。 |
| `req.ip` | 访客的地址：IPv4 是地址本身；IPv6 是它所在的 /64 网段的第一个地址。服务器设了信任反向代理、或者请求来自本机时，用 `X-Forwarded-For` 里的最后一个地址。 |
| `req.member` | 登录的会员，没有时是 `null`。见下面。 |
| `req.event`、`req.args`、`req.socket` | Socket.IO 路由的函数才有，见第 4.4 节。 |
| `req.timer` | 定时任务调用时是 `{ name, due }`：`name` 是定时任务的名字，`due` 是这次该跑的时间（UTC，`YYYY-MM-DDTHH:MM:SSZ`）。否则 `null`。 |
| `req.wait` | 等待有了回答时，见第 2.10 节。否则 `null`。 |
| `req.turn` | AI 助理说完了时，见第 2.11 节。否则 `null`。 |
| `req.assistant` | 会员自己的 AI 助理替他调用这个函数时是 `true`，否则 `false`。这种调用的请求体最多 {{func::MAX_BODY}} 字节，写下的历史里注明是助理代办。 |

**会员对象**（`req.member`，以及 `members.*` 给的）：会员的属性，再加上

- `id`：编号（整数）；
- `email`：登录用的账号（邮箱，或一个名字）；
- `name`：显示的名字；
- `end`：账号属于哪个端，`""` 是整个系统的；
- `tags`：标签的列表，从属性 `tag` 里读出来（`tag` 是一段文字，标签之间用空白或 `、,，;；+/|\` 隔开）。

属性名都是小写字母开头、只有小写字母数字和下划线、最长 40 个字符的名字，不会是 `id`、`email`、`name`、`password`、`password_hash`、`status`、`end`、`tags`、`sort`、`limit`、`offset`、`expand`。

**会员是怎么认出来的**（harness 的做法；换环境时照做，或者换成你自己的会话）：

- 会话 token 在 cookie `hc_member` 里，或者在请求头 `Authorization: Bearer <token>` 里（不以 `hc_` 开头的）。`members.login` 给的 token 就是这种会话 token。会话过期、账号停用，都算没登录。会员登录被关掉时，谁也不算登录。
- 经函数自己的网址调用：会员必须是这个函数所在的端用的账号，否则 `req.member` 是 `null`。
- 经路由调用：会员必须是发请求的那个页面所在的端用的账号。页面依次看：`Referer` 是 `/account/…` 页面时，它的 `next` 参数；请求头 `X-HC-End: <端>`（没有页面的 app 用它说明）；`Referer` 的路径。都没有时，会话的会员不论属于哪个端都算。
- 环境自己调用（定时任务、等待、AI 助理）时没有会员，也不过端的门。

### 1.4 返回值变成什么回答

- 函数返回（或 Promise 完成为）一个**普通的值**：状态 200，回答体是它的 JSON，`Content-Type: application/json; charset=utf-8`。`undefined` 当 `null`。
- 返回 **`reply(…)` 做出来的东西**：状态、头和回答体照它说的，见第 2.5 节。只有 `reply` 亲手做出来的才算：一个长得像 `{ status, body, headers }` 的普通对象，还是当普通的值发出去。
- 所有函数的回答都带 `Cache-Control: no-store`（`reply` 可以自己改）。
- 函数回答 400 以上时，访客收到的是函数自己的状态和回答体；但这次运行写下的一切都撤回（第 3.1 节）。
- **运行失败**（抛出没接住的异常、超时、超内存、返回的东西不合规矩……）：状态 500，回答体 `{"error":"这个功能出错了，请稍后再试。"}`。函数自己的出错信息只写进函数日志，不给访客。
- 返回的东西写成 JSON 以后（字节按 base64 算）超过 {{func::MAX_REPLY}} 字节，或者嵌套太深（harness 读它时，连同外面包着它的一两层，最多 127 层）：运行失败。
- 函数还没运行，harness 就先回答的：请求体太大，413 `{"error":"请求的内容太大了：最多 … MB。"}`（上限见第 3.3 节）；multipart 读不出来，400；找不到函数，404；端的门，401／403（第 1.2 节）；这个系统同时在跑（或在等数据库连接）的请求已经有 {{calls::SHARE}} 个，503 `{"error":"这个系统现在太忙，请稍后再试。"}`。

---

## 2. 全局对象和调用

全部的调用（新环境一个也不能少，名字一字不差）：

- 集合：`db.query`、`db.aggregate`、`db.get`、`db.create`、`db.update`、`db.delete`
- 系统自己的数据表：`sql`、`sql.one`、`sql.run`、`sql.many`
- 账号：`members.get`、`members.list`、`members.create`、`members.set`、`members.setPassword`、`members.setStatus`、`members.delete`、`members.login`、`members.logout`、`members.session`、`members.stamp`
- 回答和通知：`reply`、`signal`、`notify`
- Socket.IO 连接（第 4.4 节）：`socket.join`、`socket.leave`、`socket.emit`、`rooms.size`
- 上传的文件：`files.text`、`files.save`
- 小工具：`crypto.randomUUID`、`crypto.random`、`crypto.sha256`、`crypto.hmac`、`crypto.equal`、`qr.svg`
- 外部服务：`services.call`、`services.hmac`、`services.sign`、`services.verify`
- 服务器替函数做的事：`waits.set`、`waits.stop`、`waits.get`、`ai.say`、`ai.decide`、`ai.stop`、`ai.reset`、`secrets.get`、`secrets.set`
- 日志：`console.log`、`console.info`、`console.warn`、`console.error`
- 请求上的：`req.bytes()`（第 1.3 节）

名字以 `__` 开头的全局变量（`__host`、`__call`、`__run`……）是 harness 内部用的，不属于这份约定，新环境不用提供。

共同的规矩：

- 下面的调用都是**同步**的：直接返回结果，不是 Promise（`await` 它也没关系）。
- 出错时抛出一个 `Error`，`message` 是出错的原因。脚本可以用 `try/catch` 接住、接着跑，之前写下的都还在（例外见第 2.2、3.2 节）。
- 参数和结果都用 `JSON.stringify`／`JSON.parse` 来回传。
- **数据调用**：除了 `crypto.*`、`qr.svg`、`services.call`、`reply`、`console.*`，下面每次调用都算一次数据调用（`sql`、`signal`、`files.*`、`services.hmac`、`services.sign`、`services.verify`、`req.bytes()` 都算），一次运行有上限（第 3.3 节）。
- **写类调用**：`db.create`、`db.update`、`db.delete`、`members.set`、`members.create`、`members.setPassword`、`members.setStatus`、`members.delete`、`members.login`、`members.logout`、`notify`、`waits.set`、`waits.stop`、`ai.say`、`ai.decide`、`ai.stop`、`ai.reset`、`secrets.set`。一次运行调过其中任何一个（调用失败也算），或者用 `sql` 写过数据，之后就不能再 `services.call`（第 3.7 节）。harness 也按它们决定什么时候把一次运行换到写入的连接上重跑（第 3.6 节）。

### 2.1 `db`：集合

**记录的样子**（`db.get`、`db.query` 给的）：集合定义里的字段，加上

- `id`：编号（整数）；
- `_version`：版本（整数），线上这一条每改一次加一；
- `_updated_at`：最后一次改的时间，UTC，ISO 8601（`2024-05-01T08:00:00Z` 这样）。

共同的规矩：

- 函数读写的是**线上**（已发布）的记录，草稿看不到；写下的马上就是线上的，不用发布。每次写入都记进这条记录的历史，署名是 `fn:<函数文件的路径，不带扩展名>`；集合关了历史（`history: false`）时不记。
- 函数**不受**集合自己的访问规则限制：能读写任何集合的任何记录。谁能做什么，由函数自己判断。
- 写入照集合的定义检查：定义里没有的字段、类型不对、必填的没填、`unique` 的值重复、关联指向不存在的记录、媒体字段指向不存在的上传文件，都抛错；富文本会被清理。
- 集合不存在、编号不是整数，抛错。

#### `db.query`

`db.query(collection, options)` → `{ items, total, more }`：`items` 是记录的数组，`total` 是一共有几条，`more` 是这一页后面还有没有。

`options`（都可以不写）：

- `filter`：`{ 字段: 值 }`（等于），或 `{ 字段: { 运算符: 值, … } }`。运算符：`eq`、`ne`、`gt`、`gte`、`lt`、`lte`；`contains`（只用于 text 字段：含有这段文字）；`in`（1 到 100 个值的数组：等于其中一个）；`null`（`true`：没有值；`false`：有值；数字、关联、布尔以外的字段，只有空白也算没有值）。几个条件同时成立才算。
  - 只能筛 `id`，和设了 `index` 或 `unique`（或列在集合的 `indexes` 里）的字段。
  - 值的类型要和字段对得上（数字字段给数字，关联字段给整数……），日期和选项的值要合法。
  - 一条记录里有多个值的字段，只能用 `eq`（含有这个值）、`ne`（不含）、`in`（含有其中任何一个）、`null`（一个也没有）。
- `sort`：字段名，前面加 `-` 是倒序。也只能是 `id` 和设了索引的字段。没有这个字段的记录，正序排在最前，倒序排在最后；相同的再按 `id` 同方向排。不写是按 `id` 倒序（新的在前）。
- `limit`：1 到 100，默认 20。`offset`：0 或更大，默认 0。
- `owner`：只要这个会员（编号）添加的记录。
- `search`：整条记录（它的 JSON 文字）里含有这段文字的。
- `total: false`：不数总数，结果只有 `{ items, more }`。

#### `db.aggregate`

`db.aggregate(collection, options)`：数数和算总。

`options`：

- `filter`、`owner`、`search`：同 `db.query`。
- `sum`、`avg`、`min`、`max`：数字字段名的数组。
- `group_by`：按这个字段分组。日期字段可以写 `字段:day`、`字段:month`、`字段:year`。一条记录里有多个值的字段不能用。
- `group_limit`：一次给几组，1 到 {{query::MAX_GROUPS}}，默认 {{query::GROUPS}}。`group_offset`：从第几组开始，默认 0。

结果：

- 不分组：`{ count, sum: { 字段: 数 }, avg: {…}, min: {…}, max: {…} }`。只有要了的才有；没有值是 `null`。
- 分组：`{ count, group_total, groups: [{ value, count, sum: {…}, … }] }`。`count` 是全部的条数，`group_total` 是一共几组；组按 `count` 从多到少排，一样多的按 `value` 排。

#### `db.get`

`db.get(collection, id)` → 这一条记录；没有（或不在线上）是 `null`。

#### `db.create`

`db.create(collection, data, options)`：

- `data` 是一个对象：新建一条，返回新记录的 `id`。
- `data` 是对象的数组：一次新建多条，**全成或全不成**，返回 `id` 的数组（顺序和 `data` 一样）。有一条不行就抛错，信息以“第 N 条：”开头。
- 没给的字段用定义里的默认值。
- `options.owner`：会员的编号，记录算这个会员添加的（必须是存在、没停用的会员）。不给时，是 `req.member.id`（有会员的话）。
- 单例集合只能有一条记录：已经有了还要建，抛错。

#### `db.update`

`db.update(collection, id, data, options)` → `id`。

- 只改 `data` 里给的字段，其余不变；改完的整条照定义检查。
- 线上没有这一条，抛错。
- `options.version`：见第 3.5 节。

#### `db.delete`

`db.delete(collection, id)` → `id`。线上没有这一条，抛错；还有别的线上内容指向它，不能删，抛错。

### 2.2 `sql`：系统自己的数据表

- `sql(text, params)` → 行的数组，每行是 `{ 列名: 值 }`。最多 {{appdata::MAX_ROWS}} 行，多了抛错（加 `LIMIT`，分几次取）。
- `sql.one(text, params)` → 第一行，没有是 `null`。
- `sql.run(text, params)` → `{ changes, last_id }`：改了几行，最后新建的那一行的编号。
- `sql.many(text, rows)` → `{ changes, last_id }`（几次合起来的）：同一条语句，对 `rows` 里的每一组值各跑一次。`rows` 是数组的数组，最多 {{appdata::MAX_MANY}} 组。全成或全不成；出错的信息以“第 N 行：”开头。

规矩：

- `text` 是**一条**语句，第一个词是 `select`、`with`、`insert`、`update`、`delete`、`replace` 之一（不分大小写）。分号后面（引号外）还有东西，就算两条，抛错。建表、改表结构是迁移的事，不在函数里做。
- 语句里任何地方出现 `attach `、`detach `、`pragma `、`load_extension`（不分大小写），都拒绝。名字以 `_hc_` 开头的表也拒绝：那是 harness 自己记账用的表（比如 `_hc_migrations` 记录哪些迁移跑过）。
- `params` 是一个数组，按顺序填进语句里的 `?`。值：`null`；`true`／`false`（SQLite、MySQL 上变成 1／0）；整数；小数；文字；数组和对象存成它们的 JSON 文字。
- 结果里的值：整数、小数、文字、`null`；Postgres 的布尔列是 `true`／`false`。SQLite 上二进制的列给成文字 `"<N 字节>"`；Postgres、MySQL 上读不了的类型（比如二进制）抛错。数据库的其他类型（定点小数、时间、JSON……）给成它的文字。
- 语句是数据库自己的 SQL（SQLite；或者原来环境变量指定的 Postgres、MySQL），不翻译，只有 Postgres 上的 `?` 换成 `$1`、`$2`……。Postgres 上 `last_id` 是语句返回的第一行的第一列（要写 `RETURNING id`）。
- 一条语句出错时抛错，脚本可以接着跑。但下面几种，这次运行就以失败结束，之后的 `sql` 都抛错：在 Postgres 上，数据库执行时报了错的语句（harness 自己先拒绝的不算）；出错的原因让这次运行的改动不能保留（和别的运行冲突、时间用完）；语句自己把整个事务撤回了（比如 `INSERT OR ROLLBACK` 遇到冲突）。

### 2.3 `members`：账号

函数只看得到、管得了**这个端的账号**：函数所在的端用的账号；`_server/` 的函数是发请求的会员所属的端的账号，没有会员时是整个系统的账号。别的端的账号，对函数来说就像不存在。

- `members.get(id)` → 会员对象（第 1.3 节）；不存在、已停用、不是这个端的账号，都是 `null`。
- `members.list(options)` → `{ items, total, more }`。`options`：`tag`（只要带这个标签的）、`status`（`"active"` 或 `"disabled"`）、`q`（账号或名字里含有这段文字的）、`limit`（1 到 200，默认 50）、`offset`。每一项是会员对象，再加 `status`、`created_at`、`last_login`。按编号从小到大。
- `members.create(data)` → 新会员的会员对象。`data`：`email`（邮箱，或一个不带 `@` 的账号名）、`password`（至少 {{members::MIN_SET_PASSWORD}} 个字符）、可选的 `name`；其余的键都是属性（规矩同 `members.set`）。账号已经有人用了，抛错 `这个账号已经有人用了。`。不开会话。
- `members.set(id, data)` → 改完的会员对象（已停用的人是 `null`）。`data` 的每个键是一个属性：值是文字（最多 200 个字符）、数字或 `true`／`false`；`null` 是去掉这个属性；没提到的不变。属性名的规矩见第 1.3 节；一个人最多 {{members::MAX_ATTRIBUTES}} 个属性。标签写在属性 `tag` 里。
- `members.setPassword(id, password)` → 会员对象（已停用的人是 `null`）。密码至少 {{members::MIN_SET_PASSWORD}} 个字符。这个人所有的会话都结束。
- `members.setStatus(id, status)` → 会员对象，加上 `status`。`status` 是 `"active"` 或 `"disabled"`；停用马上结束他所有的会话。停用的人 `members.get` 找不到，这个返回值是看到他的办法。
- `members.delete(id)` → `{ deleted: 编号, email, name }`。永久删掉账号和它的会话。他添加的记录留着，`owner` 还是这个编号，这个编号不会再给别人。
- `members.set`、`members.setPassword`、`members.setStatus`、`members.delete` 遇到不存在或不是这个端的账号，抛错 `没有编号为 N 的用户。`。这几个和 `members.get`，编号不是整数，都抛错。
- `members.login(account, password)` → `{ token, member }`：核对账号和密码，开一个会话。`token` 是会话 token（怎么用见第 1.3 节），`member` 是会员对象。它**不设 cookie**：要的话，用 `reply` 的 `Set-Cookie` 自己设（名字不能以 `hc_`、`hc-` 开头），或者把 token 交给前端。
  - 账号或密码不对，抛错 `邮箱或密码不正确。`；密码对、账号已停用，抛错 `这个账号已被停用。`；错的次数太多被暂时锁住，或者同一个账号同时在登录的太多，也抛错。
  - 和网站自己的登录共用同一套次数限制，按账号和 `req.ip` 计。**错的密码照样计数**，即使这次运行后来撤回了（第 3.1 节）。账号和密码的细节见 `INTERFACE.md` 里关于会员账号的部分。
- `members.logout(token)` → `null`：结束这个会话。token 不对也不报错。
- `members.session(token)` → 这个会话的会员对象；会话不存在、过期、账号停用、不是这个端的账号，都是 `null`。
- `members.stamp(id)` → 24 个十六进制字符：这个人密码的指纹（他的密码哈希的 SHA-256 的前 12 个字节）。密码一改，指纹就变；用来让函数自己发出去的 token 在改密码以后作废。账号不存在或已停用，是 `null`。它不看账号是不是这个端的。

### 2.4 `signal`：通知连着的前端

`signal(name, data, options)` → `null`。

- 把 `data` 发给连着事件流或 WebSocket 路由、名字是 `name` 的那些连接（第 4 节）；Socket.IO 路由的连接，名字是路由的 `socketio`、或者连接进了名字是 `name` 的房间的，也收到（第 4.4 节）。
- **只在这次运行被保留（提交）以后才发**。运行失败、回答 400 以上、被撤回、要重跑、试运行，都不发。
- `name`：1 到 64 个字符，只用字母、数字和 `-`、`_`、`.`、`:`，否则抛错。会先变成文字（`String(name)`）。
- `data`：任何 JSON 值，写成 JSON 以后最多 {{func::MAX_SIGNAL_BYTES}} 字节，多了抛错（带上编号，让前端自己再来取）。不给是 `null`。
- `options.event`、`options.id`：事件流里这条事件的名字和 id（第 4.1 节）。去掉两边空白后要不是空的、最多 200 字节、不含换行，否则当没给（不报错）。
- `options.to`：一个会员编号，或编号的数组：只发给这些会员的连接。数组里不是整数的被丢掉；`[]`、或者一个不是整数的值，谁也不发。不给（或 `null`）是发给所有连着的人，没登录的也算。
- 一次运行最多 {{func::MAX_SIGNALS}} 个，多了抛错。

### 2.5 `reply`：自己定回答

`reply(status, body, options)`：做一个回答，函数把它返回出去。它不去问运行环境，不算数据调用。

- `status`：200 到 599 的整数；不是的话当 200。**400 以上的回答让这次运行写下的一切都撤回**（第 3.1 节）。
- 只给 `status` 和 `body`：回答体是 `body` 的 JSON（字符串也会带上引号），`Content-Type: application/json; charset=utf-8`。
- `body` 是 `ArrayBuffer`、`Uint8Array` 或别的 TypedArray／DataView：原样发这些字节；没设 `Content-Type` 时是 `application/octet-stream`。
- `options.headers`：`{ 名字: 值 }`，名字不分大小写。给了它时：
  - `body` 是字符串，并且设了一个不含 `json` 的 `Content-Type`：原样发这段文字。
  - 其他情况：发 `body` 的 JSON，没设 `Content-Type` 时补上 `application/json; charset=utf-8`。
  - 值不是字符串的，用它的 JSON 文字。`Set-Cookie` 可以是字符串数组，一项一个 cookie。
  - 函数设的头盖过默认的（包括 `Cache-Control`）。
  - **不能设**：`content-length`、`transfer-encoding`、`connection`、`keep-alive`、`upgrade`、`te`、`trailer`、`proxy-connection`。头的名字只能用 HTTP token 字符；值里不能有控制字符（制表符可以）。值里不是 ASCII 的字（比如 `Content-Disposition: attachment; filename="订单.csv"`）照它的 UTF-8 字节原样发出去。`Set-Cookie` 要写成 `名字=值; 属性…`，名字不能是 harness 自己的（`hc_`、`hc-` 开头，带 `__Host-`、`__Secure-` 前缀的也算）。犯了任何一条：这次运行失败（500），写下的都撤回。

```js
return reply(302, null, { headers: { Location: "/thanks" } });
return reply(200, csvText, { headers: { "Content-Type": "text/csv; charset=utf-8" } });
return reply(403, { error: "没有权限" });   // 访客收到 403 和这个回答体；这次运行的改动撤回
```

### 2.6 `files`：上传的文件

- `files.text(file)` → 上传文件的内容，文字。`file` 是 `req.files` 里的一项（或它的 `handle`）。最多 {{func::MAX_FILE_TEXT}} 字节，超过、或者不是 UTF-8，抛错。
- `files.save(file)` → `{ path, width, height, bytes }`：把上传的文件存进系统的上传文件夹，`path` 是它的网址；`width`、`height`、`bytes` 只有图片才有。文件名由内容的哈希决定，同样的内容存的是同一个文件。空文件抛错；图片（JPEG、PNG、GIF、WebP，按内容判断）和 PDF 最多 {{media::MAX_BYTES}} 字节，图片读不出来也抛错。**存下的文件不会因为运行撤回而删掉。** 试运行不存，返回 `{ path: null }`。
- 两个都算数据调用。`file` 不是 `req.files` 里的，抛错。

### 2.7 `crypto` 和 `qr`

这几个不算数据调用。`crypto.sha256`、`crypto.hmac`、`crypto.equal` 的参数都要是字符串，不是就抛错（`undefined` 不会被当成 `"undefined"`）；`qr.svg` 先把参数变成文字（`String(text)`）。

- `crypto.randomUUID()` → 一个随机的 UUID（第 4 版），小写。
- `crypto.random(n)` → `n` 个随机字节的十六进制文字（`2n` 个字符）。`n` 是 1 到 64 的整数，否则抛错。
- `crypto.sha256(text)` → `text`（按 UTF-8）的 SHA-256，小写十六进制。
- `crypto.hmac(key, text)` → HMAC-SHA256(`key`, `text`)，小写十六进制。
- `crypto.equal(a, b)` → `a` 和 `b` 是不是一样（比的是两者的 SHA-256），用的时间不随哪里不同而变。
- `qr.svg(text)` → 一段 SVG 文字：`text` 的二维码（中等纠错，四格白边）。`text` 太长画不成，抛错。

随机数来自操作系统。

### 2.8 `services`：外部服务

外部服务由管理员登记：名字、地址（`https://主机[/路径前缀]`，或者 `https://*.域名` 表示这个域名下的所有主机）、带密钥的方式、密钥。**密钥只在服务器上**：脚本只写服务的名字和路径；服务器自己把密钥加到请求上，只发到登记的地址，并把回答里重复出现的密钥换成 `***`。`system.json` 的 `services` 列出了原来登记的名字、地址和方式，没有密钥：新环境要自己保管密钥，按名字找到它。

带密钥的方式（`auth`）：

- `bearer`：请求头 `Authorization: Bearer <密钥>`；
- `header`：放进 `param` 指定的请求头；
- `query`：放进 `param` 指定的网址参数；
- `basic`：密钥是 `用户名:密码`，用 Basic 认证；
- `none`：不加，函数用 `services.hmac`、`services.sign` 自己签。

脚本自己写的同名请求头或参数，被密钥盖掉。

#### `services.call`

`services.call(name, path, options)` → `{ status, ok, headers, text, body }`：

- `ok` 是状态在 200 到 299 之间；`headers` 名字小写，同名的用 `", "` 连起来；`text` 是回答的文字；`body` 是把回答当 JSON 读出来的值（回答的类型含 `json`，或者文字以 `{` 开头时），读不了是 `null`。
- 只要服务回答了，不论什么状态都不抛错。连不上、超时、回答太大、地址不允许，抛错。

`options`：

- `path`（第二个参数）：以 `/` 开头，接在登记的地址后面，不能走出这个地址，不能有 `#` 和 `://`。
- `method`：`GET`、`POST`、`PUT`、`PATCH`、`DELETE`、`HEAD`。不写时，有 `json`、`form` 或 `body` 是 `POST`，否则 `GET`。
- `query`：`{ 名字: 值 }`，加到网址参数里。
- `headers`：`{ 名字: 值 }`。不能写 `host`、`content-length`、`transfer-encoding`、`connection`、`upgrade`、`te`、`trailer`、`keep-alive`、`expect`、`cookie` 和 `proxy-` 开头的。
- 请求体最多给一个：`json`（`null` 以外的任何值，发 JSON，`application/json`）、`form`（对象，发 `application/x-www-form-urlencoded`）、`body`（字符串，发 `text/plain; charset=utf-8`）。自己在 `headers` 里写了 `Content-Type` 的，用自己写的。最多 {{services::MAX_SENT}} 字节。
- `host`：只用于登记成 `https://*.域名` 的服务，而且必须写：发到这个域名下的哪台主机。
- `timeout`：等回答最多几秒，1 到 {{services::LONGEST}} 的整数（单位是秒）。不写是 {{services::TIMEOUT}} 毫秒。

另外：

- 回答最多 {{services::MAX_ANSWER}} 字节。不跟随跳转（3xx 原样交给函数）。主机解析到内网或本机地址的，不发。
- **一次运行写过数据以后，不能再调**（第 3.7 节），抛错。一次运行最多调 {{func::MAX_SERVICE_CALLS}} 次。
- 等回答的时间不算进运行的时限。
- 试运行时什么都检查、但不发，返回 `{ status: 0, ok: false, trial: true, headers: {}, text: "", body: null }`。

#### `services.hmac`、`services.sign`、`services.verify`

这三个算数据调用。

- `services.hmac(name, text, options)` → 用服务的密钥对 `text` 做的 HMAC。
  - `hash`：`sha256`（默认）、`sha1`、`sha512`；
  - `encoding`：`hex`（默认）或 `base64`；
  - `prefix`、`suffix`：加在密钥前后，再用来签；
  - `chain`：文字的数组。先用密钥依次签它们，每次的结果作下一次的密钥，最后用得到的密钥签 `text`。
  - 服务没填密钥，抛错。
- `services.sign(name, text, options)` → 用服务登记的 RSA 私钥对 `text` 的签名。`padding`：`pkcs1`（默认）或 `pss`；`hash`：`sha256`（默认）、`sha384`、`sha512`；`encoding`：`base64`（默认）或 `hex`。没登记私钥，抛错。
- `services.verify(name, text, signature, options)` → `true` 或 `false`：`signature` 是不是对 `text` 的签名，用服务登记的公钥验。`signature` 默认按 base64 读（也认 URL 安全的 base64），`encoding: "hex"` 时按十六进制读，读不出来是 `false`。`padding`、`hash` 同上。没登记公钥，抛错。
- 试运行时 `services.hmac` 和 `services.sign` 不真签，返回 `"trial-run-not-signed"`。

### 2.9 `notify`：给管理员发消息

`notify(text)` → `null`：给管理员设的通知去处（Webhook，听事件 `notify` 的那些）发一条消息。`text` 先变成文字，里面的 `<` 换成 `＜`，超过 {{hooks::MAX_TEXT}} 个字符的截断并加上 `…`；消息附带 `{ function: req.path }`。

- 消息和这次运行一起提交：运行没有保留，就不发。消息由服务器之后发出，函数不等。
- 一次运行最多 {{func::MAX_NOTIFY}} 条，多了抛错。
- `system.json` 的 `hooks` 列出了原来的去处；消息的格式见 `INTERFACE.md` 里关于 Webhook 的部分。

### 2.10 `waits`：一直等着一个外部服务

用来接一个会“回头找你”的外部服务（聊天软件的消息、稍后才有结果的支付）：函数在一次运行里设好，服务器在运行之外一直替它去问，每有一个回答，就调用一次指定的函数。

- `waits.set(key, spec)` → `null`。
  - `key`：这个等待的名字，1 到 100 个字符，不能有控制字符。同名的等待被替换（旧的还没处理的回答丢掉）。
  - `spec`：`{ service, path, then, data, method, query, headers, json, form, body, host, timeout }`。`service`、`path` 和请求的选项同 `services.call`；`then` 是有了回答时调用的函数的地址（`"/login/_fn/on-event"` 这样，可以是模块）；`data` 每次原样交回。
  - `spec` 写成 JSON 最多 {{relay::MAX_SPEC}} 字节。设的时候就按请求检查一遍，不对就抛错。
  - 一个系统最多同时有 {{relay::MAX_WAITS}} 个等待。
  - 和这次运行一起提交：运行没保留，等于没设。
- `waits.stop(key)` → 原来有这个等待是 `true`，没有是 `false`。
- `waits.get(key)` → 它的 `spec`，没有是 `null`。

服务器在运行之外做的（新环境要自己做）：对每个等待反复地

1. 照 `spec` 发请求（不占数据库连接；用 `timeout` 可以长时间挂着等），回答最多 1 MB；
2. 这期间等待被改了，这个回答丢掉、照新的重来；被停了，就此结束；
3. 运行 `then`：`req.method` 是 `"WAIT"`，没有会员，`req.wait` 是 `{ key, data, status, ok, headers, text, body, error }`。请求成功时同 `services.call` 的结果，`error` 是 `null`；请求失败时 `status: 0, ok: false, headers: {}, text: "", body: null`，`error` 是原因；
4. 隔一会儿再发：正常 {{relay::AFTER_ANSWER}} 毫秒；请求失败 {{relay::AFTER_FAULT}} 毫秒；`then` 运行失败或回答 400 以上 {{relay::AFTER_FAILED}} 毫秒。

直到 `waits.stop`。`spec` 用服务器的密钥加密保存，没有拿出来。

### 2.11 `ai`：会员的 AI 助理

harness 里每个端有一个 AI 助理，会员可以跟它对话。函数可以替一个会员把话交给他的助理（比如从聊天软件转进来的消息），等助理说完再接着处理。**这是 harness 自己的功能，拿出去以后没有了**：新环境要接自己的助理，或者不用这几个调用。

- `ai.say(member, options)`、`ai.decide(member, options)`、`ai.stop(member, options)`、`ai.reset(member, options)` → `null`。
  - `member`：会员编号，必须是这个端的、没停用的账号。
  - `options.conversation`：这段对话的名字，字母、数字、`-`、`_`，1 到 32 个。
  - `options.then`：可选，助理这一轮做完以后调用的函数的地址。`options.data`：可选，原样交回。
  - `ai.say`：`options.text`（要说的话）和／或 `options.files`（最多 {{attach::MAX_FILES}} 个）。每个文件是 `{ service, path, name, decrypt, …请求的选项 }`：服务器在这一轮开始前从外部服务取来（`timeout` 是 {{services::LONGEST}} 秒）；有 `decrypt: { key, alg: "aes-128-ecb" }` 时先解密（AES-128-ECB、PKCS#7 填充；`key` 是 32 个十六进制字符，或 16 个字节的 base64）。
  - `ai.decide`：`options.yes` 是 `true`／`false`：同意或拒绝助理正等着同意的那件事。
  - `ai.stop`：停下这一轮。`ai.reset`：这段对话从头开始。
- 和这次运行一起提交；运行保留以后才去做。一个系统最多有 {{relay::MAX_ASKS}} 件等着做。
- 这一轮结束后运行 `then`：`req.method` 是 `"ASSISTANT"`，没有会员，`req.turn` 是 `{ kind, member, conversation, data, said, pending, error, busy }`：`kind` 是 `say`／`decide`／`stop`／`reset`；`said` 是助理这一轮说的话（文字的数组）；`pending` 是等着会员同意的事 `{ id, summary, function, body }`，没有是 `null`；`error` 是出的错（文字），没有是 `null`；`busy` 是助理是不是还在忙。

### 2.12 `secrets`：函数自己保管的机密

- `secrets.get(name)` → 存的值（任何 JSON 值），没有是 `null`。
- `secrets.set(name, value)` → `null`。`value` 是任何 JSON 值，写成 JSON 最多 {{relay::MAX_SPEC}} 字节；`null` 是删掉。和这次运行一起提交。
- `name`：1 到 100 个字符，不能有控制字符。
- 值用服务器的密钥加密保存。`system.json` 的 `secrets` 只列出了名字，**值没有拿出来**：新环境要自己填上。

### 2.13 `console`：日志

`console.log(…)`、`console.info(…)`、`console.warn(…)`、`console.error(…)` 都一样：几个参数用空格连起来，字符串原样，别的用 `JSON.stringify`。不算数据调用。

harness 每次运行留前 {{func::MAX_LOG_LINES}} 行，每行前 500 个字符；运行失败或写过日志时才记进函数日志，日志只留最近的 {{func::LOG_ROWS}} 次。日志不给访客看。

---

## 3. 运行的规矩

### 3.1 一次运行是一个事务

一次运行里写下的一切，要么**全部保留**，要么**全部撤回**：集合（`db.*`）、账号（`members.*`）、通知（`notify`）、等待（`waits.*`）、交给助理的事（`ai.*`）、机密（`secrets.set`），还有系统自己的数据表（`sql`）。

**保留**的条件：不是试运行，没有出错，回答的状态小于 400。下面任何一种，都全部撤回：

- 抛出了没接住的异常；
- 超时、超内存、返回的东西不合规矩（第 1.4、2.5 节）；
- 用 `reply` 回答了 400 或以上的状态；
- 系统自己的数据表的改动不能保留（第 2.2 节）。

保留以后才做：`signal` 发出去，`notify` 的消息送出去，等待和交给助理的事开始做。

**撤回不了的**（发生在事务外面）：

- `services.call` 已经发出去的请求；
- `files.save` 已经存下的文件；
- `members.login` 遇到的错误密码：撤回以后再记一次，免得一个回答 401 的函数让人永远不会被锁。

harness 里，集合和系统自己的数据表在两个数据库里：先提交系统自己的数据表，再提交 harness 自己的。前一个拒绝提交，整次运行失败、全部撤回；后一个失败（很少见），运行算失败，而系统自己的数据表的改动已经存下了。新环境如果两者在一个数据库里，一个事务就行。

### 3.2 时限

- 一次运行默认最多 {{func::TIME}} 毫秒。
- 系统可以在 `_server/server.json` 里改全部函数的时限：`{ "run": { "time_ms": 5000 } }`（正整数，毫秒，没有上限）。
- 一条路由可以用 `time_ms` 改它自己的函数的时限（1 到 {{appdata::MAX_TIME_MS}} 毫秒）。路由的盖过系统的，系统的盖过默认的。WebSocket 路由上写的 `time_ms` 不起作用（消息的运行用系统的时限）。
- **算进时限的**：脚本本身在跑，以及它的数据调用执行的 SQL（到时还没执行完的语句被打断）。
- **不算的**：把请求读进来、写给脚本；等外部服务的回答；`members.create`、`members.setPassword` 算密码哈希；`members.login` 核对密码；等轮到写入的连接（还没写过系统自己的数据表时）。
- 超时：脚本在下一步被打断；一次数据调用做完时已经过了时限（包括它的 SQL 被时限打断），运行就此结束，脚本拿不到它的结果。运行失败（500），全部撤回。

### 3.3 其他上限

| 什么 | 上限 |
|---|---|
| 数据调用 | 每次运行 {{func::MAX_CALLS}} 次。系统可以在 `_server/server.json` 里改：`{ "run": { "calls": 1000 } }`（正整数，没有上限）。超过的那一次和之后的都抛错。 |
| `services.call` | 每次运行 {{func::MAX_SERVICE_CALLS}} 次。 |
| `notify` | 每次运行 {{func::MAX_NOTIFY}} 条。 |
| `signal` | 每次运行 {{func::MAX_SIGNALS}} 个，每个的 `data` 最多 {{func::MAX_SIGNAL_BYTES}} 字节。 |
| 请求体 | 默认 {{func::BODY}} 字节。系统可以在 `_server/server.json` 里改：`{ "max_body_mb": 50 }`（单位 MB，可以是小数），最多 {{func::MAX_SET_BODY}} 字节。超过的，函数不运行，回答 413。会员的 AI 助理替他调用时 {{func::MAX_BODY}} 字节。 |
| 返回的东西 | 写成 JSON 后 {{func::MAX_REPLY}} 字节（字节按 base64 算），不能嵌套太深（第 1.4 节）。 |
| 内存 | {{func::MEMORY}} 字节，再加上请求体和上传文件合起来字节数的 6 倍。超过，运行失败。 |
| 栈 | {{func::STACK}} 字节。 |
| import | {{func::MAX_MODULES}} 个文件（不算函数自己）、{{func::MAX_MODULE_BYTES}} 字节源码（第 1.1 节）。 |
| `files.text` | {{func::MAX_FILE_TEXT}} 字节。 |
| `sql` | 一次 {{appdata::MAX_ROWS}} 行；`sql.many` 一次 {{appdata::MAX_MANY}} 组。 |
| 路由 | {{appdata::MAX_ROUTES}} 条。 |

### 3.4 `signal` 只在保留时发出

`signal` 在运行当中只是记下来。运行保留（提交成功）以后，才按顺序发给连着的人；没保留、要重跑、试运行，一个也不发（第 2.4 节）。所以前端收到一个 signal 时，它说的改动已经存下了。

### 3.5 `db.update` 的版本检查

`db.update(collection, id, data, { version })`：`version` 是之前读到的 `_version`。线上这一条现在的版本不是它（读了以后有人改过），就不写，抛错：

`记录 5 在你读出来以后被改过了（现在是第 8 版）：请重新读一遍再改，免得盖掉别人改的。`

检查和写入是同一步，中间插不进别人。不给 `version` 就不检查，直接盖上去。

### 3.6 并发和重跑

harness 怎么同时跑很多次运行：

- 同一个系统里，会写集合或账号的运行**一个接一个**（只有一个写入的连接）；只读的运行在只读的连接上，各自看一份快照，同时跑。同一个访客地址，同一时刻最多一次运行在写入的连接上。
- 系统自己的数据表：在 SQLite 上，会写的运行在第一条语句时就拿到写锁，所以也是一个接一个；在 Postgres、MySQL 上，由数据库自己的锁决定。
- 所以，在一次运行里先读、后写，中间不会被别的运行插进来改掉（除了调外部服务之前读的，见第 3.7 节）。新环境要给同样的保证（比如每次运行一个可串行化的事务）。

**重跑**：harness 有时会停下一次运行、扔掉它做过的一切（写下的撤回、signal 不发、日志不记），**从头再跑一遍**，访客只收到最后那一遍的回答。有三种情况：

1. harness 先在只读的连接上跑一个函数（除非已经知道它会写；环境自己调用的运行直接从写入的连接开始）。它第一次做写类调用（第 2 节开头）时，如果还没调过 `services.call`，就停下，换到写入的连接上从头再跑。
2. 在写入的连接上，它第一次调 `services.call` 时，如果还什么都没写过，就停下，换到只读的连接上从头再跑；这一遍到它第一次写时，直接换到写入的连接上接着跑，不再重来。
3. 系统自己的数据表：它不带写锁读过，等它要写时，别的运行已经改了这些表（SQLite）；或者数据库报告了串行化冲突、死锁（Postgres、MySQL）。从头再跑一次（SQLite 上这次先拿写锁）。在写入的连接上第二次还这样，运行失败（500）。环境自己调用的运行不重跑，直接失败。

**调过 `services.call` 以后，永远不会重跑**（请求不会发两遍）。

所以函数要写成**重跑也没关系**的：第一次写之前，不能依赖事务以外的东西。`crypto.random`、`crypto.randomUUID`、`Date.now()` 每一遍都不一样；写之前 `files.save` 的文件可能存两次（同样内容是同一个文件，没有害处）。新环境不一定要重跑；只要每次运行是一个可串行化的事务，结果就一样。

### 3.7 先调外部服务，再写

- 一次运行做过任何写类调用（第 2 节开头；调用失败也算），或者用 `sql` 写过数据以后，`services.call` 抛错：`这次运行已经写过数据，写过以后不能再调外部服务：先调外部服务，再写数据。`
- harness 这样做，是为了等外部服务时不占着写入的连接：调外部服务的运行，在只读的连接上读、等，第一次写时才换到写入的连接。**所以调外部服务之前读到的数据，可能在它开始写之前被别的运行改了**：写之前再读一遍，或者用 `db.update` 的 `version`。
- harness 限制同时在等外部服务的运行有多少个；太多时，`services.call` 抛错 `外部服务这会儿太忙：…`。

### 3.8 服务器自己在做、新环境要替上的

函数代码以外，下面这些原来是 harness 服务器自己在做的。函数调用了它们，新环境就要做同样的事：

- **外部服务的密钥**（第 2.8 节）：保管密钥，按名字加到请求上，不让脚本看到。
- **等待**（`waits.*`，第 2.10 节）：一直替函数去问，有回答就调用 `then`。
- **AI 助理**（`ai.*`，第 2.11 节）：harness 自己的助理，拿出去就没有了。
- **机密**（`secrets.*`，第 2.12 节）：加密保管，值要重新填。
- **通知**（`notify`，第 2.9 节）：送到 Webhook。
- **定时任务**：`system.json` 的 `timers`，每个是 `{ name, path, every_minutes, at, tz_offset_minutes }`。
  - 服务器每 {{timers::ROUND}} 毫秒看一次有没有到点的。时间点从 1970-01-01 那天算起：有 `at` 时从那天的 `at`（`HH:MM`，所在时区比 UTC 快 `tz_offset_minutes` 分钟；有 `at` 的 `every_minutes` 是 1440 的整数倍），没有时从 UTC 的零点，每隔 `every_minutes` 分钟一个。
  - 到点就运行 `path` 这个函数：`req.method` 是 `"TIMER"`，`req.timer` 是 `{ name, due }`，没有会员，不过端的门，可以是模块。
  - 回答体里有 `again: true` 时，马上再运行一遍，这一轮最多 {{timers::MAX_AGAIN}} 遍；还要再来的，下一轮接着做。
  - 服务器停着时错过的时间点不补：回来以后只跑一次。新加的、或改了时间的定时任务，从它的下一个时间点开始。
  - 运行失败或回答 400 以上算失败；开始失败的那一次，发一条通知（Webhook 事件 `timer`），之后一直失败不再发。
  - 一个系统最多 {{timers::MAX_TIMERS}} 个定时任务。
- **例行任务**：`system.json` 的 `routines`，是 harness 的 AI 助手定时照着一句话去做的事，不调用函数。拿出去以后没有了，函数代码不受影响。

### 3.9 试运行

harness 里，搭建系统的人可以**试运行**草稿里的函数，会员的 AI 助理也可以**预演**一个已发布的函数（在会员同意之前，给他看会发生什么）。新环境不需要提供试运行；要提供的话，规矩一样：**什么都不留，什么都不往外发**。

- 试运行读的是草稿：集合的定义和记录是发布以后的样子；系统自己的数据表是一份副本（草稿里的迁移也执行过）。预演读的是线上的函数和线上的数据。
- 两者写下的一切最后都撤回（包括系统自己的数据表、等待、交给助理的事、机密），不管函数回答什么。
- 不往外发：`services.call` 不发，返回第 2.8 节说的试运行结果；`services.hmac`、`services.sign` 返回 `"trial-run-not-signed"`；`files.save` 不存，返回 `{ path: null }`；`notify` 和 `signal` 不发，只写进日志（从后台预览框里试运行的 signal，只发给这个系统的后台预览里开着的事件流、WebSocket 和 Socket.IO 连接，访客收不到；`socket.*` 也一样只对预览里的连接生效）；错误密码不计数。
- 搭建的人可以把最多 {{func::MAX_CHAIN}} 个试运行请求连着跑：后一个读得到前一个写下的，前一个回答设的 cookie 带给后一个，最后全部撤回。
- 试运行一条路由时，`req.path` 是请求的地址；线上经路由调用时，`req.path` 是函数的地址（第 1.3 节）。

---

## 4. 事件流、WebSocket 和 Socket.IO 路由

这三种路由不运行函数来回答请求，而是开着一条连接，把这个系统的函数发的 `signal` 送给前端。地址就是路由的 `path`（事件流和 WebSocket 按第 1.2 节匹配，Socket.IO 见第 4.4 节）。

### 4.1 事件流（`stream`）

```json
{ "path": "/api/live", "stream": "orders" }
```

- 只接 `GET`（`method` 不写，或写 `GET`），不写 `fn`，不写 `time_ms`。`stream` 是 signal 的名字，规矩同 `signal` 的 `name`。
- 前端：`new EventSource("/api/live")`。
- 回答是 Server-Sent Events（`Content-Type: text/event-stream`），带 `X-Accel-Buffering: no`（让前面的代理别攒着）。
- 这个系统的函数每次保留下来的 `signal("orders", data, options)`，只要 `options.to` 放这条连接过（第 4.3 节），就发一条事件：
  - `options.event` 给了，有一行 `event: <它>`；
  - `options.id` 给了，有一行 `id: <它>`；
  - `data:`：`data` 是字符串就原样，别的值（包括 `null`，发的是 `null`）是它的 JSON 文字；去掉其中的 `\r`；多行的文字按 SSE 的规矩分成几行 `data:`。
- 没有事件时，每 15 秒发一行 SSE 注释（以 `:` 开头），让连接别断。
- **不补发**：没连着的时候发的事件就没了；服务器不看 `Last-Event-ID`。一条连接落后超过 256 个 signal 时，落下的那些跳过。
- 连了 {{api::STREAM_LIFE}} 毫秒，服务器断开。

### 4.2 WebSocket（`socket`）

```json
{ "path": "/ws", "socket": "chat", "fn": "on-message" }
```

- `method` 不写（或写 `GET`）。`socket` 是 signal 的名字，规矩同 `signal` 的 `name`。`fn` 可以不写；写的话同普通路由的 `fn`，不能有 `?`。
- 前端：`new WebSocket("wss://<这个网站>/ws")`。不是 WebSocket 升级请求的，回答 426 `{"error":"这个地址是一条 WebSocket：页面里用 new WebSocket(…) 连它。"}`。请求带了 `Origin` 头、又不是这个网站自己的地址，回答 403。
- **服务器发给前端**：这个系统的函数每次保留下来的 `signal("chat", data, options)`，只要 `options.to` 放这条连接过（第 4.3 节）：`data` 是字符串，原样发一个文字帧；是 `null`，什么都不发；别的值，发它的 JSON 文字。没有 event 和 id。
- **前端发给服务器**：文字或二进制的消息，一条（一帧）最多 {{web::func::MAX_MESSAGE}} 字节。一秒钟之内超过 {{web::func::MESSAGES_A_SECOND}} 条，服务器断开连接（不管有没有 `fn`）。ping 由服务器自动回。
- 有 `fn` 时，每条消息运行一次 `_server/_fn/<fn>`，规矩和一次普通的运行一样（事务、时限、上限、signal）：
  - `req.method` 是 `"MESSAGE"`，`req.path` 是 `/_server/_fn/<fn>`；
  - `req.body` 是消息当 JSON 读出来的值，读不了就是消息的文字（空的是 `null`）；`req.raw` 是消息的文字（不是 UTF-8 的二进制消息是 `""`）；`req.bytes()` 是消息的字节；`req.files` 是 `[]`；
  - `req.query`、`req.headers`、`req.cookies`、`req.ip`、`req.params` 都是打开连接的那个请求的；
  - `req.member` 是打开连接时带的会话的会员（同路由，第 1.3 节），每条消息重新查一次；
  - 一条连接上的消息一条接一条地运行。
- 运行的结果只发回给发这条消息的连接：普通的值，字符串原样发文字帧，`null`／`undefined` 不发，别的发 JSON 文字；`reply(…)` 的状态不管，有头或字节的发它的回答体（是 UTF-8 文字发文字帧，否则发二进制帧），没有的同普通的值；运行失败，发 `{"error":"这个功能出错了，请稍后再试。"}`。
- 没有 `fn` 时，收到的消息不处理（照样计数）。
- 连了 {{api::STREAM_LIFE}} 毫秒，服务器断开。

### 4.3 三种连接共同的

- **这条连接是谁的**（给 `signal` 的 `to` 用）：打开连接时定下来，之后不变。依次看：harness 的会话 token（cookie `hc_member`，或 `Authorization: Bearer`）、请求带的别的 cookie 的值（harness 自己的 cookie 除外）、网址参数 `token` 和 `access_token`；长度 16 到 200 字节、是一个有效会话（账号没停用）的第一个，它的会员就是这条连接的主人，不看账号属于哪个端。都不是，这条连接没有主人，只收得到没写 `to` 的 signal。
- **连接数**：同一个访客地址最多同时开 {{api::MAX_STREAMS_EACH}} 条，整个服务器最多 {{api::MAX_STREAMS}} 条（和 harness 自己的内容事件流合起来算）。超过的回答 429 `{"error":"现在开着的实时连接太多了，过一会儿再连。"}`，带 `Retry-After: 30`。
- 只有这个系统的函数、并且被保留下来的运行发的 signal 才会送到；试运行发的不会。
- Socket.IO 的连接也算在这里：一条连接（不管是长轮询、WebSocket，还是先轮询再升级）算一条；它的主人在握手时定下来。

### 4.4 Socket.IO（`socketio`）

```json
{ "path": "/socket.io/", "socketio": "game", "fn": "game" }
```

为 Socket.IO 服务器写的前端（socket.io-client 3.x、4.x，说的是 Engine.IO 4 和 Socket.IO 5）不用改一个字，连这条路由就行。换环境时，用任何一个 Socket.IO 4 服务器（比如 Node 的 `socket.io` 包）在同一个 `path` 上照下面做。

- `method` 不写（或写 `GET`）。`socketio` 是名字，规矩同 `signal` 的 `name`。`fn` 可以不写；写的话同普通路由的 `fn`，不能有 `?`。`path` 里不能有 `:名字` 和 `*` 的段。
- **哪些请求归它**：地址是 `path`（结尾的 `/` 不算数）、或者在它下面，**并且**网址参数里有 `EIO`。没有 `EIO` 的请求不归它，照常找别的路由、页面和文件，所以 `path` 写 `/` 也行（`GET /` 照样是首页）。前端是 `io()`（默认 `path: "/socket.io/"`），或者 `io("/", { path: "/" })` 这样指定的。 端在网站地址的一个文件夹下（没有自己的域名）时，请求从哪个端的页面来，靠的是长轮询的 Referer 和会话的 `sid`：前端只用 WebSocket（`transports: ["websocket"]`）时分不出来，连到的是网站本身的路由。这样的前端要给端自己的域名，或者让它先轮询（socket.io-client 默认就是）。
- 只说 Engine.IO 4：`EIO=4`。别的版本（socket.io-client 2.x 是 `EIO=3`）回答 400 `{"code":5,"message":"Unsupported protocol version"}`，和 Socket.IO 服务器一样。
- 长轮询（`transport=polling`）和 WebSocket（`transport=websocket`）都接，先轮询再升级到 WebSocket 也行。握手说 `pingInterval` 25000、`pingTimeout` 20000、`maxPayload` {{web::func::MAX_MESSAGE}}；轮询握手的 `upgrades` 是 `["websocket"]`。请求带了 `Origin` 头、又不是这个网站自己的地址，回答 403 `{"code":4,"message":"Forbidden"}`。
- 只有命名空间 `/`。连别的命名空间，回答 `44/<它>,{"message":"Invalid namespace"}`。
- **不收二进制**：Socket.IO 的二进制包（类型 5、6）、Engine.IO 的二进制帧和轮询里的 `b…` 包，回答 `44{"message":"binary packets are not supported here"}`，然后断开。前端发的事件只能带 JSON。
- 前端发来的包，一秒钟之内超过 {{web::func::MESSAGES_A_SECOND}} 个，服务器断开（同第 4.2 节）。读不懂的包也断开。

**事件运行函数**（有 `fn` 时）。每一个前端发来的事件运行一次 `_server/_fn/<fn>`，规矩和一次普通的运行一样（事务、时限、上限、signal），一条连接上的一个接一个地运行：

- `req.method` 是 `"MESSAGE"`，`req.path` 是 `/_server/_fn/<fn>`；
- `req.event` 是事件名，`req.args` 是事件带的参数的列表（不含最后那个回调），`req.body` 是 `req.args[0]`（没有时是 `null`），`req.raw` 是 `req.args` 的 JSON 文字；
- `req.socket` 是 `{ id, rooms }`：`id` 是这条连接的 Socket.IO id（`socket.id`），`rooms` 是它现在在的房间的列表（不含它自己的 id）；
- `req.query`、`req.headers`、`req.cookies`、`req.ip` 是握手那个请求的；`req.member` 是握手时带的会话的会员（同第 4.2 节），每个事件重新查一次。

不是事件的函数也没有这三个字段：`req.event`、`req.args`、`req.socket` 只在 Socket.IO 路由的函数里有。

- **连上**：前端连 `/`（`40`）时，函数先运行一次，`req.event` 是 `"connect"`，`req.body` 是前端的 `auth`（没有是 `null`）。回答 400 以上（包括 `reply(…)` 给的状态、运行失败），连接被拒：前端收到 `connect_error`，`message` 是回答的 `error`（或 `message`，或回答本身的文字）。否则连上，前端收到它的 `socket.id`。没有 `fn` 时谁都连得上。握手以后 45 秒还没连上的，服务器断开。
- **断开**：连上的连接断了，函数运行一次，`req.event` 是 `"disconnect"`，`req.body` 是原因：`"client namespace disconnect"`（前端 `socket.disconnect()`）、`"transport close"`、`"ping timeout"`、`"parse error"`、`"forced server close"`、`"server shutting down"`。这时它已经离开了所有房间，`req.socket.rooms` 是它原来在的房间。
- **回执**：前端 `socket.emit("ask", 7, (answer) => …)` 要回执时，函数的结果就是回执：普通的值原样；`reply(…)` 的回答体当 JSON 读，读不了是文字；运行失败是 `{"error":"这个功能出错了，请稍后再试。"}`。不要回执时，结果不发。回执在这次运行发给这条连接的东西之后。
- 前端发 `connect`、`disconnect` 这类 Socket.IO 自己的事件名，当读不懂的包。

**对这条连接做的事**（只能用在 Socket.IO 路由的函数里，别处调用抛错）：

- `socket.join(room)`、`socket.leave(room)`：进、出一个房间。`room` 的规矩同 `signal` 的 `name`。
- `socket.emit(event, ...args)`：只发给这条连接，前端收到 `event` 事件。`event` 1 到 200 字节。
- 这三个和 `signal` 一样**只在这次运行被保留以后才做**，按调用的顺序，和 `signal` 排在一起：先 `socket.join("g1")` 再 `signal("g1", …)`，它自己也收得到。它们和 `signal` 合起来一次运行最多 {{func::MAX_SIGNALS}} 个。
- `rooms.size(room)` → 现在在这个房间里的连接数（这次运行自己的连接按它进出以后算）。算一次数据调用。

**`signal` 怎么送到**（第 2.4 节）：保留下来的 `signal(name, data, options)`，发给这个系统的 Socket.IO 连接里

- 路由的 `socketio` 就是 `name` 的所有连接（Socket.IO 服务器的 `io.emit`），以及
- 进了名字是 `name` 的房间的连接（`io.to(name).emit`），

`options.to` 放过的那些（第 4.3 节）。前端收到的事件名是 `options.event`，没给是 `name`；`data` 是事件的参数，是 `null` 时事件不带参数。

**换到别的 Socket.IO 服务器**：事件 `"connect"` 对应 `io.use` 或 `connection` 里的检查，`"disconnect"` 对应 `socket.on("disconnect")`，别的事件对应 `socket.on(event, (...args, ack) => …)`，用函数的结果调用 `ack`；`socket.join/leave/emit` 照名字对应；`signal(name, data, { event })` 对应 `io.to(name).emit(event ?? name, data)`（`name` 是路由的 `socketio` 时是 `io.emit`）；`rooms.size(room)` 对应 `io.sockets.adapter.rooms.get(room)?.size ?? 0`。
