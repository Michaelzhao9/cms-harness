## Webhook：原来发出去的通知

系统里发生某些事时，harness 会往设好的去处（一个 webhook 地址）发一条消息。`system.json` 的 `hooks` 列出原来的去处：`kind` 是哪一种，`host` 是地址的主机名，`events` 是它听哪些事。**完整的地址和签名密钥是机密，没有拿出来**，要向系统的主人重新要。新后端照下面的样子发，原来的接收方不用改。

### 事件

| `event` | 什么时候发 | `data` 里的键 |
|---|---|---|
| `submit` | 访客或会员在网站上新建了一条记录（表单 `POST /<集合>/new` 或内容接口） | `collection`、`id`、`record` |
| `member` | 访客自己注册了账号（后台或函数建的账号不发） | `id`、`email`、`name`、`end` |
| `notify` | 函数里调用了 `notify(文字)`，而且这次运行算数（没有出错、回答不是 400 及以上） | `function` |
| `timer` | 定时任务开始出错（连着出错只发第一次） | `timer`、`path`、`error` |
| `publish` | 发布了修改 | `release_id`、`published`、`note`、`by` |
| `publish_request` | harness 的助手申请发布 | `request_id`、`targets`、`note`、`by` |
| `routine` | harness 的例行任务开始做不成（连着做不成只发第一次） | `routine`、`status`、`error` |
| `upgrade` | harness 有新版本 | `version`、`date`、`security`、`notes` |
| `test` | 设置页上点“发送测试”（不能订阅，只发给被测的那个去处，立刻发，只试一次） | 没有键 |

`publish`、`publish_request`、`routine`、`upgrade` 说的是 harness 自己的事（草稿发布、AI 助手、升级），拿出去以后没有了，除非新后端有对应的东西。

各事件的 `text` 和 `data`：

- `submit`：`text` 是 `「<集合的标题>」有一条新提交`，后面每行一个 `<字段标题>：<值>`，最多 8 行（空的字段跳过，每个值超过 120 个字符的截成 120 个再加 `…`，富文本取纯文字）。`data.collection` 是集合名，`data.id` 是新记录的编号，`data.record` 是这条记录各字段的值（键是字段名）。
- `member`：`text` 是 `新会员注册：<账号>`。`data` 是新会员的 `id`、`email`（规整后的账号）、`name`、`end`（账号属于哪个端，`""` 是网站本身）。
- `notify`：`text` 是函数给的文字。`data.function` 是这个函数的路径，如 `/teacher/_fn/grade`（接住自定地址的函数是 `/_server/_fn/<名字>`）。一次运行最多 {{func::MAX_NOTIFY}} 条，试运行不发。
- `timer`：`text` 是 `定时任务“<名字>”出错了：<原因>`。`data` 是任务名 `timer`、它调用的函数 `path`、原因 `error`。
- `publish`：`text` 是 `<谁> 发布了 <几> 处修改：<说明>`。`data.published` 是发布了的东西的列表，每项像 `record:12`、`collection:<名字>`、`view:<名字>`、`file:<路径>`、`setting:<名字>`、`notes`；`by` 是谁。
- `publish_request`：`text` 是 `助手申请发布 <几> 处修改：<说明>`。`data.targets` 是申请发布的东西（写法同上）。
- `routine`：`text` 是 `例行任务“<名字>”没做成：<原因>`。`data.status` 是 `failed`、`no_admin` 或 `no_model`。
- `upgrade`：`data` 是新版本的版本号、日期、是否安全更新、说明。
- `test`：`text` 是 `这是一条测试消息：通知已经接通。`，`data` 是空对象。

`text` 的处理：

1. 记下时，里面的 `<` 都换成全角的 `＜`。
2. 超过 {{hooks::MAX_TEXT}} 个字符的，截成 {{hooks::MAX_TEXT}} 个字符再加一个 `…`。
3. 发的时候，`submit`、`member`、`publish`、`timer` 这几种在后面加一个换行和后台的链接：后台的地址加上 `/admin/c/<集合>`、`/admin/people`、`/admin/releases`、`/admin/timers`。这是 harness 后台的页面；新后端可以换成自己后台的地址，或者不加。

### 怎么发

- 每条消息是一个 HTTP `POST`，请求头 `Content-Type: application/json`、`User-Agent: cms-harness`，body 是 JSON。
- 超时 10 秒；不跟随重定向；不走代理；地址解析出的 IP 只要有一个不是公网地址（内网、本机等），就不发。
- 对方的回答最多读约 4 KB，用来判断收没收下。

### 自定义地址（`kind` 为 `custom`）

不是下面认得的那些服务的地址，都算自定义。body：

```json
{
  "event": "member",
  "text": "新会员注册：a@example.com\nhttps://example.com/admin/people",
  "data": {
    "id": 12,
    "email": "a@example.com",
    "name": "小周",
    "end": ""
  },
  "site": "网站的名字",
  "at": 1767225600
}
```

- `event`：事件名，见上表。
- `text`：给人看的一段话，照上面处理过（含后台链接）。
- `data`：结构化的内容，见上表。
- `site`：网站的名字。
- `at`：发出时的 Unix 时间（秒）。

请求头：

- `X-Harness-Event: <event>`
- `X-Harness-Timestamp: <at，同一个数>`
- 设了签名密钥时，再加 `X-Harness-Signature: sha256=<签名>`。

签名：HMAC-SHA256，密钥是签名密钥（UTF-8 字节），签的内容是 `<时间戳>.<body>`，即 `X-Harness-Timestamp` 的十进制文字、一个英文句点、**实际发出的 body 字节**；结果写成小写十六进制。body 里键的先后不作保证，所以签名一定要对发出去的原始字节算；接收方也应对收到的原始 body 验签，不要解析后再序列化。每次重试都用当时的时间重新填 `at` 和时间戳、重新签名。

### 认得的服务

`kind` 由地址本身认出来（主机名不分大小写；“及其子域”指主机名等于它或以 `.<它>` 结尾）。这些服务要自己的格式，不带上面的 `X-Harness-*` 头。下面的“标题文字”指 `【<网站名>】<text>`。

| `kind` | 认法 | body | 签名密钥 | 算收下了 |
|---|---|---|---|---|
| `feishu` 飞书 | `feishu.cn`、`larksuite.com` 及其子域 | `msg_type` 为 `"text"`，`content.text` 为标题文字 | 见下 | 2xx，且回答 JSON 的 `code`（没有就看 `StatusCode`）为 0 |
| `wecom` 企业微信 | `qyapi.weixin.qq.com` | `msgtype` 为 `"text"`，`text.content` 为标题文字，截到 2048 字节以内（不切断字符） | 不用 | 2xx，且 `errcode` 为 0 或 `"0"` |
| `dingtalk` 钉钉 | `oapi.dingtalk.com` | `msgtype` 为 `"text"`，`text.content` 为标题文字 | 见下 | 2xx，且 `errcode` 为 0 或 `"0"` |
| `slack` | `hooks.slack.com` | `text` 为标题文字 | 不用 | 2xx |
| `gchat` Google Chat | `chat.googleapis.com` | `text` 为标题文字 | 不用 | 2xx |
| `discord` | `discord.com`、`discordapp.com` 及其子域，路径以 `/api/webhooks/` 开头 | `content` 为标题文字的前 2000 个字符，`allowed_mentions.parse` 为空列表 | 不用 | 2xx |
| `telegram` | `api.telegram.org` | `chat_id` 取原地址查询参数里的 `chat_id`（是整数就发数字，否则发文字），`text` 为标题文字的前 4096 个字符；发到去掉查询参数的地址 | 不用 | 2xx，且 `ok` 为 `true` |
| `teams` | `api.powerplatform.com` 及其子域 | 一张 Adaptive Card，见下 | 不用 | 2xx |
| `bark` | `api.day.app` | `device_key` 取原地址路径的第一段，`title` 为网站名，`body` 为 `text`；发到同一主机的 `/push`，不带查询参数 | 不用 | 2xx，且 `code` 为 200 |
| `ntfy` | `ntfy.sh` | `topic` 取原地址路径的第一段，`title` 为网站名，`message` 为 `text`；发到同一主机的 `/`，不带查询参数 | 不用 | 2xx |
| `serverchan` Server酱 | `sctapi.ftqq.com`，或 `push.ft07.com` 及其子域 | `title` 为网站名的前 32 个字符，`desp` 为 `text` | 不用 | 2xx，且 `code` 为 0 |
| `pushplus` | `pushplus.plus` 及其子域 | `token` 取原地址查询参数里的 `token`，`title` 为网站名，`content` 为 `text`，`template` 为 `"txt"` | 不用 | 2xx，且 `code` 为 200 |
| `custom` 自定义 | 其他 | 见上一节 | 见上一节 | 2xx |

只有 `custom`、`feishu`、`dingtalk` 用签名密钥，三家各不相同：

- **飞书**：body 里多两个键：`timestamp` 是当前 Unix 时间（秒）的文字，`sign` 是 Base64(HMAC-SHA256(密钥 = `<秒>` + 换行 + `<签名密钥>`，内容为空))。
- **钉钉**：body 不变，在地址的查询参数后面追加 `timestamp=<毫秒>` 和 `sign=<Base64(HMAC-SHA256(密钥 = 签名密钥，内容 = <毫秒> + 换行 + <签名密钥>))>`（按 URL 编码）；`<毫秒>` 是当前 Unix 秒数乘 1000。
- **自定义**：见上一节。

`teams` 的 body：

```json
{
  "type": "message",
  "attachments": [
    {
      "contentType": "application/vnd.microsoft.card.adaptive",
      "contentUrl": null,
      "content": {
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "type": "AdaptiveCard",
        "version": "1.2",
        "body": [
          {
            "type": "TextBlock",
            "text": "【网站名】……",
            "wrap": true
          }
        ]
      }
    }
  ]
}
```

### 什么时候发、失败了怎么办

- 事情发生时，消息先写进待发队列。`submit`、`publish`、`notify` 的消息和这件事在同一个数据库事务里写：事情被撤回，消息也就没有了。
- 每个去处的队列最多 {{hooks::MAX_WAITING}} 条，满了以后新的消息直接丢掉。
- 服务器每 {{hooks::ROUND|s}} 秒看一次队列。每个去处每次只发一条，就是它最早的那一条（先进先出）；不同去处同时发。
- 发之前先把这条的下次发送时间推到 1 分钟后，再发：几台服务器共用一个数据库时只有一台会发它；发到一半服务器停了，1 分钟后再发。
- 算收下了（见上表）：从队列删掉。
- 没收下：第一次失败后 1 分钟再发，以后每次失败 5 分钟后再发，一共试 {{hooks::TRIES}} 次，还不行就丢掉。排在它后面的消息一直等着它。
- 消息没有编号，不去重：同一条可能收到不止一次（比如对方收下了，回答却超时了）。接收方要去重就自己做。
