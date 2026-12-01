<p align="center">
  <img src="docs/images/banner.zh.svg" alt="CMS Harness：说出想要的应用，AI 把它建成草稿，你看一遍再点发布。" width="100%">
</p>

<h3 align="center">后台不用学。说一句它就干活，哪里不顺手说一句就改。<br>改动先是草稿，上线要你点头。</h3>

<p align="center">
  页面、后端、数据、账号、AI 对话、接口，全在<b>一个 13 MB 左右的下载包</b>和<b>一个 SQLite 文件</b>里（想用 Postgres 也行）。<br>
  不用 Node，不用 Redis，不用打包。
</p>

<p align="center">
  <a href="https://github.com/Michaelzhao9/cms-harness/releases"><img alt="最新版本" src="https://img.shields.io/github/v/release/Michaelzhao9/cms-harness?color=f5b700&labelColor=1d1d1f"></a>
  <a href="https://github.com/Michaelzhao9/cms-harness/actions/workflows/ci.yml"><img alt="测试" src="https://img.shields.io/github/actions/workflow/status/Michaelzhao9/cms-harness/ci.yml?branch=main&label=tests&labelColor=1d1d1f"></a>
  <a href="https://github.com/Michaelzhao9/cms-harness/stargazers"><img alt="GitHub stars" src="https://img.shields.io/github/stars/Michaelzhao9/cms-harness?style=flat&color=f5b700&labelColor=1d1d1f"></a>
  <a href="LICENSE"><img alt="License: AGPL-3.0" src="https://img.shields.io/badge/license-AGPL--3.0-1d1d1f"></a>
  <img alt="Rust 1.98+" src="https://img.shields.io/badge/rust-1.98%2B-1d1d1f">
  <img alt="内置 MCP" src="https://img.shields.io/badge/MCP-built%20in-f5b700?labelColor=1d1d1f">
  <a href="https://glama.ai/mcp/servers/Michaelzhao9/cms-harness"><img alt="Glama 上的 CMS Harness MCP 服务" src="https://glama.ai/mcp/servers/Michaelzhao9/cms-harness/badges/score.svg"></a>
</p>

<p align="center">
  <a href="#-快速开始">快速开始</a> ·
  <a href="#-有什么">功能</a> ·
  <a href="#-接入-agent">接入 agent</a> ·
  <a href="#-参考">参考</a> ·
  <a href="README.md">English</a>
</p>

<p align="center">
  <img src="docs/images/demo-zh.webp" alt="演示：在后台的对话里说要一个作业系统，助手建好数据、学生端、老师端和打分的函数，全是草稿；在预览里看过两个端，点发布，最后在环境页看到三个端和它们共用的数据。" width="100%"><br>
  <sub>一句话，从空环境到带两个端的应用。界面和每一步都是真实的程序在跑；为了能重复录制，这段里模型的回复是按脚本回放的。</sub>
</p>

传统后台要一项一项手动点，学起来慢，不顺手的地方也改不了。给客户做的系统交出去以后，客户自己什么都改不了，小修改全回到开发者手里。CMS Harness 把这两件事都变成一句话：说一句它就干活，哪里不顺手说一句就改，改完先是草稿，人看过、点了头才上线。

**给谁用：** 给客户做系统的开发者和工作室，用它来搭、来交付。学校、小公司、单位把它装在自己的服务器上：数据在自己手里，防护自带，以后想改什么，自己说就行。

部署这一个程序，它就是整个环境，也是管理它的后台。打开后台直接说“首页做成工作室的主页”“加一个预约表单”，或者“给老师和学生各做一个界面，学生交作业，老师打分”，内置的对话助手就去建数据、写页面、写后端的函数，再建好管理它们的界面。它做的一切都是**草稿**：人看过改动、点了**发布**（或者同意它的发布申请），线上才会变。

哪里不满意？不用再想一句提示词，**直接在页面上拖、拉、改字**，新建网页、加导航都是填两个格子的事，手动改过的每一处都能单独撤销。你自己的 agent（Claude Code、Codex 或任何 MCP 客户端）也能通过内置的 MCP 做同样的事。

## 哪里不一样

| 🛡️ 上线要你点头 | 📦 什么都不用装 | 🧩 不只是网站 | 🌐 页面是你自己的 |
| --- | --- | --- | --- |
| 内容、页面、后端的函数、设置、后台界面全是草稿。每一处改动新旧对照给你看，不要的取消勾选。每次发布都有记录，可以恢复。 | 一个可执行文件就提供网站、后台、对话、会员账号和接口。数据是一个 SQLite 文件，也可以用 Postgres，整站备份是一个 zip。 | 一个环境里可以有多个端：每种使用者一个界面，各有进门规则，数据共用。后端是沙箱里的函数，小程序和 App 用同一套接口。 | HTML、CSS、JavaScript，支持模板、JSX、TypeScript，React、Vue 用 import map 加载，不用打包。也可以整站导出成静态文件。 |

## 和同类有什么不同

| | 装在哪 | AI 改什么 | 交出去以后谁来改 |
| --- | --- | --- | --- |
| Lovable、Base44 | 厂商的云（代码能导出，编辑器和 AI 不能自托管） | 整个应用的代码 | 离开它的编辑器，就得找开发者改代码 |
| NocoBase | 自己的服务器 | 数据和数据模型；界面在无代码编辑器里拼 | 主人在编辑器里自己配 |
| Directus、Strapi、WordPress | 自己的服务器 | 内容和数据（AI 助手、MCP） | 网站和后台本身还要开发者改 |
| PocketBase | 自己的服务器，一个文件 | 没有 AI，前端自己写 | 开发者 |
| **CMS Harness** | **自己的服务器，一个文件** | **页面、后端函数、数据，连后台界面本身** | **主人说一句就改，上线要主人点头** |

只做内部表单和审批流程的话，NocoBase 更成熟（插件、工作流），值得先看看。

## 🚀 快速开始

```sh
curl -O https://raw.githubusercontent.com/Michaelzhao9/cms-harness/main/docker-compose.yml
docker compose up -d
docker compose exec cms-harness cms-harness admin 你的邮箱          # 打印管理员密码，只显示一次；第一个建的就是最高管理员
```

打开 `http://localhost:4200/admin` 登录。网站本身在 `http://localhost:4200/`。

然后打开 **设置 → 对话用的模型**，选一家服务、填密钥、点「检测」。或者选 **ChatGPT**，点 **Continue with ChatGPT**，用你自己的 ChatGPT 套餐来跑对话，不用密钥。好了，开口说话就行。

<details>
<summary><b>不用 Docker：下载程序或从源码编译</b></summary>

<br>

在 [Releases](https://github.com/Michaelzhao9/cms-harness/releases) 下载 Linux（x86_64、arm64）、macOS（Apple 芯片）、Windows 的程序，或者从源码编译（需要 Rust 1.98 或更新版本）：

```sh
git clone https://github.com/Michaelzhao9/cms-harness.git
cd cms-harness
cargo build --release
./target/release/cms-harness admin 你的邮箱          # 新建后台管理员，打印密码，只显示一次
./target/release/cms-harness                        # 启动，监听 127.0.0.1:4200
```

打开 `http://127.0.0.1:4200/admin` 登录。
</details>

<details>
<summary><b>放到正式域名上</b></summary>

<br>

把 `HC_ORIGIN` 设成对外的网址，必须和浏览器地址栏完全一致（`https://example.com`）；在 `docker-compose.yml` 里就是 `HC_ORIGIN` 那一行。HTTPS 有两种做法：

- **程序自己来** 🆕：把域名解析到服务器，启动时设 `HC_TLS=auto`。它自己监听 443 和 80，每个网址第一次被访问时自己去 Let's Encrypt 申请证书，到期前自己续。只给这个环境自己的网址申请：网站、前面加 `www.` 的、后台单独的网址、每个端的子域名、各语言的域名。80 端口回答 Let's Encrypt 的验证，别的请求都转到 https。用 1024 以下的端口要有权限（Linux 上 `setcap cap_net_bind_service=+ep`；Docker 里可以直接用）。
- **或者**在前面放一个反向代理（Caddy、nginx）负责 HTTPS。这时直接运行程序，它只监听本机地址。

**每个端一个子域名** 🆕：在域名解析里加一条 `*.example.com` 指向服务器，然后在**设置 → 端的网址**里选它（或者设 `HC_END_SUBDOMAINS=1`），保存时会先检查这条解析。之后每个端都在自己的子域名上：`teacher.example.com`，以后新建的端也一样，不用再设。原来的 `/teacher/…` 地址会跳过去；端里没有的页面（它的页面里链到 `/about` 的）是网站的；会员登录一次，在每个端都算登录。用反向代理时，`*.example.com` 也要转给程序。

国内服务器要先备案。

对话用的模型也可以不在设置里配，改用环境变量：`LLM_PROVIDER`（`anthropic` 或 `openai`）、`LLM_API_KEY`、`LLM_MODEL`、`LLM_BASE_URL`。不配模型时，后台和接口照常可用，只是没有对话。
</details>

## ✨ 有什么

> 标 🆕 的是 0.4 和 0.5 新增的。

### 让 AI 动手，而且放心

- 🤖 **AI 动手，人来点头。** 🆕 助手改完会申请发布：环境先把检查全跑一遍，再在对话里给你一张申请卡片，你点同意才上线。你在对话里说过“做完直接发布”，这次对话里它就直接发布：它要引用你的原话，环境核对确实是你自己打的字。也可以在 **设置 → 对话做完直接发布** 里给自己的所有对话一次说好。不管哪一种，直接上线的只有助手在这次对话里自己改的东西，每次直接发布都能在卡片上撤回；对话里一旦读过外面来的内容（网页、访客或会员写的东西），就回到先问你。记录、网页、上传文件里的文字，它只当数据，不当指令，冒充你的话也不算。
- ⏰ **到点让助手做事。** 🆕 “每天早上 8 点把昨天的订单汇总成一篇公告”：到点它自己做，做完照样等你同意，或者按你设它时说的话直接发布。每次做了什么，**环境** 页上都能点开看。
- 📝 **什么都是草稿。** 内容、集合、页面、后台界面、设置，发布前都是草稿。线上网站永远只显示已发布的版本，不管谁来访问。草稿和线上可以并排对比。
- 🗂️ **后台跟着网站走。** 网站加了表单、会员、订单，助手在同一轮里就建好管理它们的界面。后台左边的导航像文件夹 🆕：每个端一个文件夹，点开是这个端的页面用到的内容，网站自己的栏目是里面的小文件夹；两个端都用的内容，两边都看得到。哪个端都没用上的内容单独列在最后一栏「还没用上的内容」，旁边一个按钮就能让对话把它做到网站上。
- 🔍 **写完自己先查一遍。** 助手用 `check_page` 把草稿页面真的渲染一遍：有没有报错、死链、缺的文件、整张原图直接放上去的图片；函数用 `run_function` 先试运行，什么都不会真的写入。长任务它会列出任务清单，同一步原地打转就停下来。
- 🧠 **什么模型都能用。** Claude、OpenAI、Gemini、DeepSeek、通义千问、Kimi、智谱 GLM、豆包、硅基流动、Mistral、xAI、Groq、OpenRouter，本机的 Ollama、LM Studio，或任何兼容 OpenAI 的接口。填好密钥就能列出可用的型号。 🆕 也可以完全不用密钥：**用 ChatGPT 账号登录**，对话用的就是你 ChatGPT 套餐里本来就含的用量，走的是 OpenAI 给开源应用的官方登录。在自己电脑上运行时登录完会自己回来；服务器在别处时，把浏览器最后停住的那行地址粘贴回来就行。登录信息存在 `<HC_DATA>/chatgpt.json`，只有服务器的用户能读，不进数据库，也不进备份。🆕 Claude 订阅也能用，走的是**服务器上装的 Claude Code**：在服务器上用 `claude auth login` 登录一次（Anthropic 自己的登录页；没有浏览器的服务器用 `claude setup-token` 和 `CLAUDE_CODE_OAUTH_TOKEN`），模型服务里选 **Claude（用这台服务器上登录的 Claude Code）**，对话就通过这个程序跑，用量算在你的套餐里，说明和工具仍是环境自己的。环境自己不做 Claude 登录，也碰不到登录凭证：Anthropic 的条款不允许别的应用这样做。
- 📎 🆕 **文件直接拖给它。** 图片、PDF、Word、Excel、PowerPoint、文本、zip，拖进对话框、粘贴或点选都行：图片先显示出来再慢慢上传，每个文件一张卡片。“照这份报价单建一个产品表”“把这张图放到首页”，它读得到里面的内容：PDF 在能读 PDF 的模型那里原样发过去，其它情况取出里面的文字；Word、Excel、PowerPoint、文本文件和 zip 压缩包同样取出文字。读不出来的文件会照实告诉你，也照实告诉模型。
- 🔌 **你的 agent 也能接。** 内置 MCP 服务和 REST 接口，59 个工具，密钥分权限（`read`、`write`、`structure`、`publish`）。
- 💬 🆕 **在聊天软件里指挥它。** 微信、Telegram、飞书、钉钉、企业微信、Slack、Discord、WhatsApp、LINE、QQ 都能连。到 设置 → 连接聊天软件，或者直接对助手说“连一下微信”：微信是扫一个二维码（走微信官方给机器人的接口，连上的是一个单独的机器人，不是你的微信号）；Telegram 是把 @BotFather 给的口令填进卡片，再扫配对码；其余几种，页面上写着在那个软件的后台要点哪几步、要填哪几项，保存后给你一个地址（填回那边）和一个配对码（在那边发给机器人）。之后在那边发消息，就和在后台的对话框里说话一样；发布照样要你同意，回一句“同意”或点一下按钮。只有连上的那一个人说的话算数，群里说的不听。微信和 Telegram 还能收图片和文件，其余几种目前只读文字。全部走各家的官方接口；它们都对着模拟的服务测过，**还没有哪一种被真人从头到尾连通过**（只验证过真服务会给二维码、会拒绝假凭证），遇到问题请告诉我们。
- 🌍 **对话联网搜索（默认关闭）。** `web_search` 和 `fetch_page` 走自己部署的 SearXNG、Brave 或 Tavily，任何模型都能用。网页内容只当资料，不当指令；内网和本机地址每一次跳转都会检查，读不了。
- 📚 **技能。** 从 GitHub 或 zip 安装技能文件夹（带 `SKILL.md`），对话遇到相关的事会自己去读。

### 一个环境，多个系统 &nbsp;<sup>新</sup>

- 🏠 **harness 是房子，系统住在里面。** 一个系统是一套自己的数据：自己的数据库、上传的文件、端和人员，系统之间互不相通，一个出了问题碰不到另一个。比如一家公司的官网是一个系统，员工管理是另一个。后台左上角点名字就能在系统之间切换。
- 🔌 **前端不动，后端来迁就它。** 别人做好的网页放进来，一个字都不改：AI 先读出它要向后端请求哪些地址（`read_front_end`），再在这个系统里照着长出后端，答得和它原来的后端一模一样。系统的后端写在 `_server/` 下面：`routes.json` 把地址对到函数，`migrations/` 里的 SQL 建表，函数里用 `sql(…)` 读写这个系统自己的表（`app.db`），`interface.md` 写清楚每个地址。`check_system` 一次检查整个后端。
- 📦 **拿出去也能活。** `cms-harness take-out <系统>` 把一个系统整个拿出去：访客看到的页面、它自己的数据、接口说明。没有 harness 的任何东西，别人照着接口说明给它配个后端就能接着用。
- 👥 **一个系统一份名单。** 新建的系统里，每个人只有一个账号，带着自己的身份；每个端决定让哪些身份进来。
- 🤖 **AI 能新建、切换、删除系统。** 在对话里说「另做一套员工管理」，AI 建好系统、换进去接着搭。删除和换数据库只在你亲口说了、并点了这个系统的名字时才做。

### 不只是网站：一个环境，多个端 &nbsp;<sup>0.3 新增</sup>

- 🧩 **每种使用者一个端。** 网站本身是第一个端；学生和老师、顾客和店员要用不同的界面时，助手给每一种人建一个端（`/teacher/`、`/student/`；在**设置**里打开一个开关，就是每个端一个子域名：`teacher.example.com`）🆕，各有自己的页面和进门规则，数据是整个环境共用的。进门规则可以是“登录会员”，也可以是一句条件，比如 `member.kind == 'teacher'`。门由系统把，页面不用自己检查。后台左边列出所有端，「环境」页一眼看到每个端和它们共用的数据。
- 📦 **现成的项目整个包进来。** 🆕 已经有一个做好的网站或网页应用？在 **环境** 页上传它的 zip（或者让你的 agent 调 `wrap_project`）：构建结果放进一个端，写死的地址自动改到这个端的网址下，调用它原来后端的地址指到这个端的函数下，写在页面里的脚本移成文件；放不进来的（源码、服务器端代码、不认识的文件）列出来，而不是整包拒收；没有页面用到的脚本、数据和说明（和页面放在一起的 server.js、package.json、README.md）也留在外面并列出来，浏览器拿不到它们。然后它自己查一遍适配情况（`check_end`）：哪个后端地址或表单还没有函数接、哪些东西来自别的网站、哪个文件找不到，每一条带着在哪、怎么补，助手照着补到通过为止。原来的服务器代码不会在这里运行：它做的事用函数和集合重新搭。
- ⚙️ **后端也是它写的。** 页面脚本和规则做不了的事（下单同时扣库存、算总分、要查几张表才能决定的权限），助手写成服务器端的函数：`_fn/order.js` 就是网址 `/_fn/order`。函数跑在沙箱里，没有文件，网络只能用管理员登记的外部服务，时间和内存都有上限；一次运行是一个事务，出错就什么都不留。函数之间可以 import 共用的代码，可以验证别的服务发来的调用的签名，环境还能自己定时调用它（放回超时没付款的库存、每月结账）。它和别的站点文件一样是草稿，发布后才生效，写完可以先试运行。
- 👥 **会员、属性和访问规则。** 访客可以注册登录，和后台管理员是两套账号。会员可以带你自己定的属性（`kind: teacher`、`class: 3`），系统不给它们任何含义。每个集合的读、新增、修改、删除各有规则：一个词（所有人、登录会员、只看自己的、不公开），或一句条件，比如 `record.owner == member.id or member.kind == 'teacher'`。读的规则同时过滤每个人看到的列表和总数；记录自己的页面、站内搜索和关联展开也按同一条规则，规则让谁看，谁才找得到。🆕 规则还能往这条记录以外看：有没有某条成员关系、关联记录的字段、今天的日期。会员也能上传自己的文件，只有看得到的人才打得开。
- 📱 **小程序和 App 用同一个后端。** 内容接口按同一套规则读、提交、修改、删除；没有 cookie 的客户端用令牌登录；`_fn` 下的函数就是它们自己的接口。
- 📡 **页面跟着数据变。** 🆕 聊天、看板、几个人一起改的列表：页面问“上次以后变了什么”（`/changes?after=…`），或者开着一条实时的连接，每个变化收到一次，和列表一样按读规则只给看得到的。每条记录都有版本号，按旧版本做的修改会被拒绝（409），不会悄悄盖掉别人改的。
- 🔔 **有事发到群里。** 🆕 在 **设置 → 通知** 贴上群机器人或推送服务的地址（飞书、企业微信、钉钉、Slack、Discord、Telegram、Teams、Google Chat、Bark、ntfy、Server酱、PushPlus，是哪一家从地址上认；别的服务填你自己的地址），有人提交了内容、发布了修改、有新会员注册时就发一条消息；函数里用 `notify("…")` 发自己的消息。发到哪里只有管理员能定，对话和密钥都加不了去处。
- 🔑 **接别家的服务，密钥不外露。** 🆕 管理员在 **设置 → 外部服务** 登记支付、短信、地图、AI 这类服务：地址和密钥，要签名的（支付宝、微信支付）再填签名用的私钥和平台的公钥。函数用名字调它：`services.call("sms", "/send", {json})`，密钥由服务器自己加到请求上，只发到登记的地址下面，回答里出现的密钥也会被抹掉。密钥加密保存，存好以后不显示给任何人，管理员、助手和函数都看不到；签名和验签用 `services.sign`、`services.verify`、`services.hmac`，密钥不出服务器。
- 🛡️ **自带防护，不用设置。** 🆕 环境里建出来的每个页面和接口天生在同一道门后面：按地址也按网段限速、拦下漏洞探测、不给批量采集训练数据的 AI 爬虫和脚本工具看页面（搜索引擎照常放行；替用户查资料的 AI 助手也放行，`/llms.txt` 给它们列好了页面；自称同一个爬虫的所有地址合用这个名字每分钟的页数，冒名的采集器占不到便宜）、翻页太快的访客要先在浏览器里通过一次验证（翻得越凶越难过）、公开接口每分钟给一个访客的记录有上限、页面里藏着只有爬虫才会点的链接、慢吞吞占着连接的会被断开，全程不依赖外部服务。🆕 长得像攻击的请求（注入语句、想跳出目录的路径）直接拒绝，反复发的会被关在门外，一个接一个去试不存在的地址的也一样；页面的访问量突然远超平时，所有还没通过浏览器验证的访客在几分钟内都要先验证，不跑脚本的洪水拿到的只是一个很小的页面；IPv6 访客按 /64 计数；后台自己的地址也计数（只减速，不会被关在门外）。后台里没有它的开关：它一直开着，级别写在代码里（`src/shield.rs`），对话、密钥和后台账号都改不了。🆕 设置上面的**运维**页实时显示服务器（请求、响应时间、内存、磁盘）、每个端的状态，以及拦下了什么、来自哪个地址；管理员可以在那里封禁一个地址，反复再来的地址每次被关的时间翻倍。

### 直接在页面上动手改 &nbsp;<sup>0.2 新增</sup>

- ✏️ **预览里点哪改哪。** 一条小工具栏可以改字号、粗细、颜色、对齐、圆角、阴影、内边距。双击直接改字。
- 🖱️ **拖动、缩放、复制、删除。** 元素会自动吸附到旁边元素的边和中线。方向键微调，Cmd/Ctrl+Z 撤销。
- 🖊️ **画笔：点哪加哪。** 文字、矩形、圆、线、按钮，还有上传的图片。
- 📱 **按宽度分别调。** 只改电脑、平板或手机上的样子，也能把某个宽度恢复成电脑版。
- ⚠️ **只提醒，不乱猜。** 手动调过的元素跑出屏幕、盖住别的内容、字小于 12 px，工具栏上会计数，点一下跳到每一处。
- 🤝 **AI 知道你改过什么。** 它看得到你的手动调整，重写页面时会带着走；会丢掉某处调整的重写，要你同意才执行。
- 🧾 **手动改过的每一处都记着，可以单独撤销。** 🆕 工具栏上的铅笔会数出上次发布以来你手动改了几处。点开能看到每一处改了什么（哪个元素、旧的和新的），点一下就在页面上找到它，任何一处都能单独撤销，过了几天也行，不只是 Cmd/Ctrl+Z 撤销最后一步。手动的改动和对话的改动一样，会在草稿上标出来。
- 🧭 **导航就是一张清单。** 🆕 工具栏上的**导航**把网站的菜单列成一行一项：名字和去向。改名字、改去向、上移下移、删除、加一项。
- ➕ **填两个格子就新建一个网页。** 🆕 标题和网址：新网页用首页的版式，勾一下就同时加进导航。链接和按钮可以改去向，元素可以往前、往后挪。
- 🗂️ **不用对话也能建端、建内容。** 🆕 在**环境**页，新建一个端只要名字、网址、谁能进；新建一种内容只要名字和它有哪几项，像给表格定几列。程序要用的英文名由系统来起。对话通过工具能做的事，也都能在每个工具一张的表单里手动做（**高级**，给熟悉的人用）。

手动调整和别的改动一样，也是草稿。

### 真正的网站

- 🔗 **每条内容自动有自己的页面。** 写一个详情模板，集合里每条记录就有自己的页面和干净的网址（`/news/鼓手大赛`，中文标题就是中文网址）。改了网址名或分类，旧网址永久跳转。正文里的链接认的是那条记录而不是网址，所以永远不会断；发布会留下死链时直接拦下。
- 🌏 **任意多种语言。** 一条内容、多种语言：文字分语言翻译，图片、日期、价格共用。每种语言有自己的网址（`/en/…` 或单独的域名）、回退顺序、hreflang，日期和金额按语言格式显示。过期的译文会标出来，对话还能把所有语言自动同步成草稿。
- ⚡ **动态网站，静态网站的速度。** 线上页面会缓存，一次发布只重算它影响到的页面。`cms-harness export` 能把整个网站导出成静态文件，放到任何 CDN 上。🆕 页面和接口的读取有自己的数据库连接，不用等写入；一次发布 2 万条记录，SQLite 上大约半秒，Postgres 上大约 5 秒。
- 🧩 **技术栈随你，不用打包。** HTML 加 `{{ }}` 模板，还能写 CSS、JavaScript、JSX、TypeScript（访问时自动转换）。React、Vue、Three.js 通过 import map 加载；用 Vite 打包好的网站也能整个上传。
- 🖼️ **照片不用自己处理。** 上传的照片自动扶正、去掉拍摄地点和时间这些信息、最长边缩到 2560 以内并压缩（一张 7 MB 的照片存下来约 0.5 MB）；存成 PNG 的照片会变成 JPEG，透明图和小图原样保留。页面里 `{{ img(item.cover, alt=item.title) }}` 写出整个图片标签：各种宽度的缩小版、宽高、延迟加载；只要网址时用 `{{ item.cover|thumb(640) }}`。对话里附的图，模型看到的是缩小的一份，原图存进媒体库，助手可以直接把它放到页面上。
- 🔎 **全文搜索。** 页面里用 `search("关键词")`，接口 `GET /api/v1/search`，还有 `search` 工具。中文不用词库也能搜，访客只会搜到自己能看的内容。

### 管理和运行

- 👑 🆕 **三种角色，一层管一层。** 最高管理员任命管理员和编辑，谁管整个环境、谁只管其中几个端也由它定；管理员管自己范围里的编辑。只管几个端的管理员在自己的端里什么都能改（页面、函数、结构、内容），别的他看不到；编辑只改内容、发布内容。他们的对话助手受同样的限制。
- 🗂️ **直接管任何数据。** 每个集合的列表都能搜索（记录里任何地方的文字，草稿也搜得到）、导出成 CSV、把 CSV 里的行导入成草稿。导入前每一行都先检查，有一行不对就一行都不进；导出的表格里，会被表格软件当成公式执行的内容已经处理过。🆕 也可以直接在对话里说：“把待发货的订单都改成已发货”“价格都打九折”。助手按任何字段选出记录，作为一批草稿一起改（给同样的值，或者用一小段脚本按每条算），告诉你一共多少条、给你看几条改前改后，你点一次同意就整批上线。哪次发布错了，一步撤回。草稿之后网站上又改过的字段（比如顾客中途取消了订单），发布时不会被草稿盖掉：发布会停下来，说出是哪一条。
- ⏰ **定时发布。** 在「发布前看一遍」里选一个时间，到时间按普通发布的检查和记录上线。
- 💾 **备份和恢复。** 整站（数据库和上传的文件）打成一个 zip，在 **设置 → 备份** 下载，或运行 `cms-harness backup`。恢复前会先检查备份，并把现在的整站另存一份。在后台里备份和恢复只有最高管理员能做 🆕：备份里是整个环境，所有管理员的账号也在里面。
- 🗄️ **SQLite 或 Postgres。** 🆕 默认是一个文件。设了 `HC_DATABASE_URL`，整个环境就在 Postgres 上：第一次启动时自己把全部内容转过去，要换回来用 `cms-harness convert`。在一种数据库上做的备份可以恢复到另一种里。连接按地址里的 `sslmode` 走 TLS。
- 🗺️ **SEO 基础，自动做好。** `sitemap.xml` 和 `robots.txt` 跟着每次发布更新，每种语言都有。
- 🈶 **中文和英文。** 后台在设置里切换，对话按管理员的语言回答。

<table>
  <tr>
    <td width="50%"><img src="docs/images/workbench-zh.webp" alt="后台：左边的对话建好了作业系统并列出每一处改动，右边的预览是带两扇门的首页，发布按钮上显示 13 处待发布。"></td>
    <td width="50%"><img src="docs/images/publish-zh.webp" alt="发布前看一遍：每一处待发布的改动，各有一个勾选框。"></td>
  </tr>
  <tr>
    <td align="center"><sub>左边对话，右边草稿，改动都标出来。</sub></td>
    <td align="center"><sub>发布前看一遍：每一处改动，不要的取消勾选。</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/environment-zh.webp" alt="环境页：网站、学生端、老师端，各自谁能进，还有它们共用的数据。"></td>
    <td width="50%"><img src="docs/images/built-zh.webp" alt="建出来的线上首页：学生端和老师端两扇门。"></td>
  </tr>
  <tr>
    <td align="center"><sub>一个环境里的每个端，和它们共用的数据。</sub></td>
    <td align="center"><sub>一句话之后的线上首页：各走各的门。</sub></td>
  </tr>
</table>

## 🔌 接入 agent

用 `cms-harness key <名字> [write] [structure] [publish]` 生成密钥，然后在支持 HTTP 的 MCP 客户端里加上：

```json
{
  "mcpServers": {
    "cms-harness": {
      "type": "http",
      "url": "http://127.0.0.1:4200/mcp",
      "headers": { "Authorization": "Bearer hc_..." }
    }
  }
}
```

密钥不给 `publish` 权限，你的 agent 干一整天，线上网站也纹丝不动。

也可以直接用 REST：`GET /api/v1/tools` 列出这把密钥能用的工具和参数，`POST /api/v1/tools/<工具名>` 调用。

## 🔧 底层

- 大约 31,000 行 Rust：[axum](https://github.com/tokio-rs/axum)、SQLite（内置，带全文搜索）、模板用 [minijinja](https://github.com/mitsuhiko/minijinja)，JSX 和 TypeScript 用 [oxc](https://oxc.rs) 转换，服务器端函数跑在 [QuickJS](https://bellard.org/quickjs/) 里（[rquickjs](https://github.com/DelSkayn/rquickjs)）。
- 750 多个测试，每次推送到 main 都连同 clippy 一起跑；同一套测试在 Postgres 上也全部通过。
- 客户端接受的话，回答用 gzip 压缩。
- 后台是服务端渲染的 HTML 加原生 JavaScript，配严格的 Content-Security-Policy，没有前端打包。
- 密码用 Argon2id 哈希。细节见 [SECURITY.md](SECURITY.md)。

## 📖 参考

<details>
<summary><b>命令行</b></summary>

| 命令 | 作用 |
| --- | --- |
| `cms-harness` | 启动服务 |
| `cms-harness admin <邮箱> [admin\|editor]` | 新建管理员或编辑，或重置他的密码。环境里建的第一个账号就是最高管理员 |
| `cms-harness key <名字> [write] [structure] [publish]` | 生成一把接口密钥（只显示一次） |
| `cms-harness admin-origin <网址\|off>` | 把后台放到自己的网址上；`off` 切回和网站同一个网址 |
| `cms-harness backup [文件.zip]` | 把整站（数据库和上传的文件）备份成一个 zip |
| `cms-harness restore <文件.zip>` | 用备份替换整站（先停掉正在运行的服务） |
| `cms-harness export <目录>` | 把线上网站导出成静态文件（`HC_ORIGIN` 设成它要放的网址） |
| `cms-harness convert <来源> [--replace]` | 把另一个数据库（`postgres://…` 或 SQLite 文件）的全部内容复制进现在用的数据库 |

后台的账号分三种，一层管一层。**最高管理员**（创建这个环境的那个账号）什么都可以做，备份、恢复和任命管理员只有它能做。**管理员**改页面、函数、结构和内容，看得到运维和定时任务，也管理编辑；管理整个环境的管理员还管环境的设置（密钥、模型、技能、通知发到哪里、函数能调哪些外部服务）和升级。**编辑**写内容、发布内容，别的都不碰。

🆕 **只管几个端的账号。** 最高管理员可以给一位管理员或编辑划定“只管哪几个端”；管理员也可以这样给自己管的编辑划范围，只能分自己管理的端。被划了范围的账号，后台里只看得到自己的端和这些端的页面用到的内容。只管几个端的管理员在这些端里什么都能改：端文件夹下的页面、模板和服务器函数，它们用到的集合和界面，端自己的设置和人员，还有这些端的编辑；运维和定时任务他只看得到自己端的，看不到服务器的。对管理员来说，范围说的是后台给他看什么、让他做什么，不是数据上的一堵墙：页面模板和函数读得到任何集合，让一个人当管理员就是信任他。墙在编辑这个角色上：只管几个端的编辑只改、只发布这些端用到的记录，不写模板、函数和结构，也不会被告知别处还有什么（问到范围外的东西，得到的回答和“没有这个东西”一字不差）。他们的对话助手受同样的限制。没有划范围的账号管理整个环境。
</details>

<details>
<summary><b>数据库：SQLite 或 Postgres</b></summary>

用哪种数据库是整个环境的选择，在服务器启动时定。环境里的一切（每个端、后台、接口、备份）都在选定的那一种上。

- **SQLite**（默认）：什么都不用设。数据库是一个文件 `<HC_DATA>/harness.db`。一个数据目录只开一个服务：在同一个目录上再启动一个，它会说已经有服务在用这个目录，然后停下。命令（`backup`、`admin`、`key` 等）在服务运行时照样能用。
- **Postgres**：设 `HC_DATABASE_URL=postgres://用户:密码@主机:5432/库名`。要 Postgres 14 或更新。库要先建好，表在第一次启动时自己建。
- **连 Postgres 用 TLS**：在地址里加 `sslmode`，读法和 libpq 一样。`?sslmode=verify-full` 加密，并检查服务器的证书由信任的机构签发、证书上有地址里的主机名；`verify-ca` 只查签发、不查名字；`require` 加密但不查证书；`prefer` 服务器支持就加密，不支持就照常不加密；`disable` 不加密。不写 `sslmode` 就和以前一样不加密：这时服务器和 Postgres 要在同一台机器或同一个内网里。证书按浏览器信任的根证书检查（程序里自带），用自己的 CA 就加 `&sslrootcert=/path/ca.crt`（这时 `require` 也会检查签发，和 libpq 一样）；自己签发自己的证书也可以直接写在这里。主机名要写在证书的 subjectAltName 里，和浏览器的要求一样，只写在 CN 里的不算。所有连接（写连接、读连接、转换、备份）都这样打开。

**转换由环境自己完成。** 数据目录里还放着 SQLite 文件时，带着指向一个空 Postgres 库的 `HC_DATABASE_URL` 启动，它会先把全部内容复制过去再开始服务：内容、草稿、历史、账号、登录状态、设置。它在 stderr 里说明正在做什么、复制了多少行、用了多久。搜索索引会重建，行数逐表核对，全部在一个事务里：只要有一步失败，Postgres 里什么都不留，SQLite 文件原样不动，服务器停下并说明原因。转完以后 SQLite 文件留作副本，改名为 `harness.before-postgres-<时间>.db`，不会再被打开。不只是启动服务，任何命令都会先做这件事，所以在新的 Postgres 上运行 `cms-harness admin` 不会另起一个空站。上传的文件在数据目录里，不用动。搬到 Postgres 以后，忘了设 `HC_DATABASE_URL` 就启动，服务器不会开一个空站，而是停下并说明：环境已经在 Postgres 上了。

已经有内容的 Postgres 库不会被这样写入：服务器照常用它，并在 stderr 里说明旁边的 SQLite 文件没有被用到。要明确地把一个数据库的内容放到另一个里，两个方向都用：

```bash
# 换回 SQLite：去掉 HC_DATABASE_URL，然后
cms-harness convert postgres://用户:密码@主机:5432/库名
# 或者从一个 SQLite 文件、另一个 Postgres 复制进现在用的数据库
cms-harness convert /path/to/harness.db
```

`convert` 把内容复制进环境现在设定要用的数据库。这个数据库必须是空的；加 `--replace` 则先把它另存到 `<HC_DATA>/backups/` 再替换。来源不会被清空，也不会被改名。运行前先停掉服务；来源属于另一个数据目录时，`uploads` 目录要自己复制过来。

**备份在两种数据库上是同一种东西。** 备份永远是一个 zip，里面是一个 SQLite 文件和上传的文件，所以在 SQLite 上做的备份可以恢复到 Postgres，反过来也行。

**一条记录占多少地方。** 一条线上的记录存一份文档；集合没有设 `history: false` 或 `search: false` 的，还要在历史里存一个版本、在全文索引里存一条。在 SQLite 上一条一条写入的小记录，每条大约 1.4 KB。删掉记录不会让 SQLite 文件变小：腾出来的地方留给之后写入的内容，历史里也还留着删掉的内容。

**两种数据库还有哪些不同。** 搜索在两边找到的记录相同，但排序不同（SQLite 用 BM25，Postgres 看词出现的多少）。Postgres 存不了带 NUL 字符的文字。在 Postgres 上，备份和恢复是逐行复制而不是复制一个文件，所以更慢，并且要把最大的一张表放进内存。两种数据库上，页面和接口的读取都有自己的数据库连接（`HC_READERS`），不用等写入；写入（包括函数的运行）在同一个连接上排队。SQLite 文件同一时刻只有一个写入者，别的进程正在写时，这边的写入最多等 5 秒；在 Postgres 上，写入等的是别的事务正占着的那些行，两台服务器连同一个数据库时，各自先读再改同一条记录并不会被隔开。连同一个 Postgres 库的几台服务器上，函数的运行也像在一台上一样轮流来：等别的运行结束了，这一次的 500 毫秒才开始算。**设置 → 数据库** 里能看到环境现在用的是哪一种。
</details>

<details>
<summary><b>网站页面</b></summary>

刚部署好的网站只有一个内置页面：显示站点名和进后台的链接。其他页面都是助手（或你的 agent）写的**网站文件**：

- HTML 模板：`collection("news", limit=10, sort="-date")`、算页码用的 `count("news", filter={...})`（`collection()` 一次最多返回 100 条）、`record("news", 3)`、`search(request.query.q, limit=20)`（每条结果带 `_collection` 和 `_snippet`）、写出整个图片标签的 `img(item.cover, alt=item.title)`、当前登录的会员 `member`（连同它的属性）、站点名 `site.name`。
- CSS、JavaScript，以及 JSX / TypeScript / TSX（访问时自动转换）。
- 第三方库通过 import map 从 `https://esm.sh` 加载（`set_site_settings`），不需要打包；别处打包好的网站可以整个上传（`upload_site_bundle`），或者连同它的后端调用一起包进一个端（`wrap_project`，见上面）。

线上网站永远只显示已发布的版本，不管访客带什么 cookie 或请求头。草稿只在后台的预览里看得到。

**记录页面。** 访客能看的集合，只要网站里有详情模板，每条记录就自动有页面：模板叫 `集合名/_item.html`，全站通用的叫 `_item.html`，模板里用 `item` 取这条记录。网址来自集合的 `url` 规则，默认 `/集合名/{slug}`；也可以用 `{id}`、某个字段（`{year}`）或关联字段的网址名（`/products/{category.slug}/{slug}`）。记录新建时从标题生成网址名，之后改标题网址不变；改网址名是草稿，上线后旧网址一直跳转到新的。链接到记录用 `item.url`（或 `/_r/编号`）：粘贴进正文的本站链接会自动存成这种形式，显示时总是记录现在的网址。

**多语言。** 在 **设置 → 网站语言** 设网站用哪些语言（或用 `set_site_settings` 的 `languages`），第一种是默认语言。其他语言的网址在 `/语言代码/` 下或用单独的域名，也可以设回退语言。文字和富文本字段会翻译（`translate: false` 的字段各语言共用）；集合设 `untranslated: "hide"` 时，没翻译的记录不出现在其他语言里。翻译用 `set_translation` 或在记录编辑页里写，作为草稿存在记录里，`translation_status` 列出缺翻译和过期的内容。模板里有 `lang`、`dir`、`languages`（这一页的所有语言版本，做语言切换用）和 `suggested_lang`；`{{ "…"|t }}` 读站点文字表；`|date`、`|number`、`|money("EUR")` 按语言格式化。模板里写成 `/about` 的链接，在英文页面上会通向 `/en/about`。hreflang 和多语言 sitemap 自动加好。

**图片。** 上传的 JPEG、PNG、WebP 存下来之前会处理一遍：按 EXIF 扶正并去掉 EXIF（拍摄地点、时间、设备），最长边超过 2560 就缩小，JPEG 重新压缩（能小五分之一以上，或者本来就要重做时才换）；不透明的大 PNG 转成 JPEG 不到原来四成就转。透明的图、小的 PNG、GIF 和 PDF 原样保留。`/uploads/<文件名>?w=640` 给出一份缩小的图，宽度取五档之一（384、640、828、1200、1920），只生成一次，之后一直用；PNG 还是 PNG，JPEG 和 WebP 变成 JPEG，不会放大。模板里 `{{ img(item.cover, alt=item.title, sizes="50vw", class="cover") }}` 写出整个 `<img>`：`srcset` 里是比原图窄的各档，带原图的宽高和 `loading="lazy"`；一屏里最先看到的那张加 `eager=true`。只要网址的地方用 `|thumb(640)`。

**缓存和导出。** 没登录的访客看到的线上页面会缓存，直到它读过的内容再次发布（响应头 `x-cms-cache` 显示 hit 或 miss）。`cms-harness export <目录>` 导出所有公开页面（含记录页面）、网站文件、上传文件、`sitemap.xml`、`robots.txt` 和 `404.html`；把 `HC_ORIGIN` 设成这些文件要放的网址。表单和登录还是要靠服务器，命令会列出用到它们的页面。

`/sitemap.xml` 列出已发布的页面（不含被别的文件 extends、include 的布局和片段，也不含 `_` 开头的文件），带上每页最近一次上线的日期；`/robots.txt` 指向它。两者都跟着每次发布更新。网站里有同名文件时用网站自己的。
</details>

<details>
<summary><b>手动调整页面</b></summary>

在草稿预览里选中一个元素：点一下不会触发任何动作的地方、长按，或者右键。元素上方的工具栏可以改字号、粗细、斜体、下划线、颜色、对齐、样式预设、圆角、阴影、内边距，对所有宽度生效或只对当前宽度生效；还能复制、删除、上移或下移一层、在当前宽度隐藏。双击可以改模板里写的文字。

- **移动和缩放。** 拖动元素来移动，拉手柄来缩放，都会吸附到旁边的元素，按住 Alt 关掉吸附。方向键每次移 1 px，Shift+方向键移 10 px。Cmd/Ctrl+Z 撤销，Shift+Cmd/Ctrl+Z 重做。Delete 删除元素，Cmd/Ctrl+D 复制一份。
- **画笔**（预览右下角）在你下一次点击的位置加上文字、矩形、圆、线、按钮或一张上传的图片。选中的图片可以换成另一张。
- **共用的元素。** 元素所在的模板被别的页面共用时，会标出「共用 · N 页」，它的调整可以限定在当前页面。
- **宽度。** 调整存在你正在看的那个宽度上。电脑版预览不会窄于 1024 px，面板更窄时按比例缩小显示。
- **和 AI 一起。** `get_site_file` 会返回 `hand_edits`，重写文件时这些调整跟着走；会丢掉某处调整的重写会被拒绝，除非带上 `replace_hand_edits: true`。

属性和取值都来自固定的列表，输入的文字会转义、不可能变成模板代码，只有上传的文件能放进模板。
</details>

<details>
<summary><b>服务器端函数</b></summary>

`_fn` 文件夹下的站点文件（`.js` 或 `.ts`）是服务器端的函数，网址是去掉扩展名的路径：`_fn/order.js` 是 `/_fn/order`，`teacher/_fn/grade.js` 是 `/teacher/_fn/grade`。放在某个端的文件夹里就归那个端，只让会员进的端，它的函数也只让会员调。源码永远不会被当成文件发出去。

```js
export default function (req) {
  // req.method, req.path, req.query, req.body, req.member（没登录是 null），
  // req.headers, req.raw, req.ip, req.timer
  const mine = db.query("orders", { owner: req.member.id, limit: 100 });
  if (mine.total >= 3) return reply(409, { error: "每人最多 3 单" });
  const id = db.create("orders", { item: req.body.item });
  return { id };
}
```

- 数据：`db.query(集合, {filter, sort, limit, offset, search, owner})`、`db.get(集合, 编号)`、`db.create(集合, 数据)`（第三个参数 `{owner: 会员编号}` 让记录归那个会员，像他自己加的一样）、`db.update(集合, 编号, 数据)`（第四个参数 `{version}` 是读到的 `_version`：这期间记录被改过就失败，不会盖掉）、`db.delete(集合, 编号)`。给 `db.create` 一个数组就一次写多条（最多 500 条，只算一次数据读写，全部写入或一条都不写），返回编号的数组。写入照样算在这次运行的半秒里，不过 500 条在 Postgres 上也只要几十毫秒，SQLite 上几毫秒，一次运行写得下几千条。`db.query` 返回 `{items, total, more}`；传 `total: false` 就不数总数，返回 `{items, more}`，集合很大时快得多。读写的是线上的数据，写入立即生效，和别的写入一样要通过字段校验，历史里记在 `fn:<文件>` 名下。函数不受集合访问规则的限制：谁能做什么，由函数自己判断。
- 会员：`members.get(编号)` 返回这个会员的 `id`、`email`、`name` 和属性，`members.set(编号, {kind: "teacher"})` 设属性（值写 `null` 是去掉）；会员是谁（邮箱、名字、密码）函数改不了。 账号由你发、不让访客自己注册的系统（公司的员工后台）还可以：`members.create({email, password, name, 其余的键是属性})` 建一个账号（密码至少 6 位，不受访客注册每小时 10 个的限制，不会替他登录），`members.setPassword(编号, 新密码)` 给忘了密码的人换一个（他原来登录着的地方都退出），`members.setStatus(编号, "disabled" 或 "active")` 停用、恢复一个账号（停用的人登录不了，`members.get` 也找不到他）。谁能让函数这么做，照样要在函数里自己判断。
- 汇总：`db.aggregate(集合, {filter, group_by, sum, avg, min, max})`。分组时一次列 100 组（`group_limit` 最多 1000），`group_total` 是一共有多少组，没列完用 `group_offset` 接着取。
- 通知：`notify("库存不足：" + item)` 发到 **设置 → 通知** 里接好的群，一次运行最多 5 条；运行不算数（出错、试运行）就不发。
- 回答：返回值就是 JSON；要别的状态码用 `reply(状态码, 内容)`。
- 共用的代码：`_fn` 下名字以 `_` 开头的文件，或者放在 `_fn` 里以 `_` 开头的文件夹里的文件（`_fn/_lib.js`、`shop/_fn/_shared/money.js`）是模块，没有网址，只给函数文件 import：`import { yuan } from "./_lib.js"`。只能用相对路径、写出扩展名，只能引入 `_fn` 文件夹里的 `.js`、`.mjs`、`.ts` 文件（哪个端的都行）。一个函数最多引入 30 个文件、共 1 MB。引入的文件不存在时函数写不进去；它没发布，函数也发布不了。
- 外部服务：`services.call(名字, 路径, {method, query, headers, json | form | body})` 向在 **设置 → 外部服务** 登记的服务发一个请求，返回 `{status, ok, headers, text, body}`（`body` 是读成 JSON 的回答）。路径只能接在登记的地址后面；密钥按登记的方式加上（`Authorization: Bearer`、一个请求头、网址参数或 Basic），回答里出现的会被抹掉；不跟随跳转；最多 10 秒、1 MB，一次运行最多 5 次，每次都记在 `function_log` 里。等回答的时间不算在半秒里，等的时候用的是只读连接，不耽误别人写入：所以一次运行先调外部服务、再写数据，写过以后就不能再调。`services.hmac(名字, 文字, {hash, encoding, prefix, suffix, chain})` 用服务的密钥签（阿里云的 `密钥&`，AWS SigV4、腾讯云 TC3 的派生密钥用 `prefix` 和 `chain`），`services.sign(名字, 文字)` 用它的私钥做 RSA 签名（SHA256withRSA，base64；`{padding: "pss"}`），`services.verify(名字, 原文, 签名)` 用平台的公钥（公钥或证书）验对方的签名。试运行不会真的发请求，也不真的签名：`services.call` 返回 `{status: 0, trial: true}`，`hmac`、`sign` 给一个假的签名，所以草稿碰不到外面的任何东西；真的接通要发布以后试。同时在等外部服务的运行最多占一半的只读连接，再多的会马上得到「太忙」。
- `crypto`：`crypto.randomUUID()`、`crypto.random(n)`（n 个随机字节的十六进制，1 到 64）、`crypto.sha256(文字)`、`crypto.hmac(密钥, 文字)`（HMAC-SHA256 的十六进制）、`crypto.equal(a, b)`（用固定的时间比较两个字符串）。验证码和令牌必须用 `crypto.random`，不要用 `Math.random`。
- 请求的原样：`req.headers`（名字小写；`cookie`、`authorization` 和代理加上的头不给）、`req.raw`（请求内容的原文，一个字节都没动；`req.body` 是解析后的值）、`req.ip`。这样就能验 webhook 的签名：`crypto.equal(req.headers["x-signature"] || "", "sha256=" + crypto.hmac(SECRET, req.raw))`。
- 定时任务：`set_timer` 让环境自己调用一个函数，每隔 `every_minutes` 分钟一次，或者每天在 `at`（`"03:00"`，配合 `tz_offset_minutes`）跑。函数收到的 `req.method` 是 `"TIMER"`，`req.timer` 是 `{name, due}`，没有会员，也不过端的门；path 写成模块那样的文件（`/_fn/_jobs/sweep`），外面就调不到它。做不完的事分批做：返回 `{ again: true }` 会马上再被调用，一轮最多 20 次。服务器停过以后，到点没跑的只补跑一次。定时任务也是草稿，发布后才开始跑；**环境** 页列出它们和上一次运行的情况。
- 一次运行是一个事务：抛出异常、被中止，或者回答 400 及以上，它写的都不保留。
- 限制：最多运行 500 毫秒（数据读写执行的 SQL 也算在内，开始前排队等写入、等外部服务回答不算）、32 MB 内存、200 次数据读写，请求内容最大 64 KB。没有文件和进程，网络只有 `services`，也没有 `setTimeout`。
- 出错时访客只看到“这个功能出错了”，原因在 `function_log` 里。
- `run_function` 试运行草稿里的函数，什么都不会真的写入；要验签名时带上 `headers` 和 `raw`，`timer: true` 让它像定时任务那样被调用。后台预览里页面调用函数（GET）也是试运行。
- 导出成静态网站时，函数不会被导出，也不能工作。
</details>

<details>
<summary><b>会员和访问规则</b></summary>

`set_member_login` 打开访客账号后，网站就有 `/account/signup`、`/account/login`、`/account/logout` 页面和 `/api/v1/members/*` 接口，网站的账号出现在后台左边「网站」下面的「配置」里，叫「会员」。会员不能登录后台。 账号都由你发的网站，用 `set_member_signup` 把访客自己注册关掉：`/account/signup` 和注册接口就没有了，登录照常。

**每个端有自己的账号。**账号在哪个端建、在哪个端注册，就是哪个端的，账号名也只要在这个端里不重复（网站和门店端可以各有一个 `admin`）；`move_member` 或人员页上的「移到…」可以把账号挪到别的端。以前的版本所有端共用一份名单：升级时按各端的标签分开，分不清的端（没有标签，或者它的人也带着别的端的标签）先继续用网站的名单，等把人挪过去。账号只能在那个端的页面上登录，到了别的端的页面、函数和内容接口里就是没登录的访客。确实是同一批人要用两个端时（网站的会员中心、学生端和家长端），用 `set_end` 的 `accounts` 让一个端改用另一个端的账号；`signup: true` 让访客能在某个端自己注册。集合仍然是所有端共用的，规则里写 `member.end == 'shop'` 就只给某个端的账号用。

一个端的使用者是你发账号的人（公司的员工）时，给 `set_end` 的 `tags` 写上他们的几种职责（`["销售", "仓库", "会计"]`）：后台左边这个端的下面、它的内容之后，会自动多出「人员」页（不写 `tags` 也会有：只要这个端有门，或者它的文件里读了登录的人），在那里新建账号（一个邮箱，或者没有邮箱的人用一个名字；密码至少 6 位）、点选标签、换密码、停用。一个人的标签存在他的 `tag` 属性里，用顿号连着（`销售、仓库`），端里的函数读 `req.member.tag` 决定每种标签能做什么；harness 自己不管标签的含义。对应的工具是 `create_member`、`set_member_password`、`set_member_tags`。

**端里的 AI 助理。** 一个端可以给它自己的每个会员配一个助理：会员在这个端里对它说话，它只能替这个会员调用这个端自己已发布的函数，用的是这个会员的身份，走的是页面调函数的同一道门，所以函数拒绝这个人，也就拒绝他的助理。读取直接做，是试运行，函数写了什么都不留下；改动先由环境试运行一遍（什么都不留），再停下来等这个会员本人同意，只有带着他自己登录状态的请求（或者他自己配对的微信账号的回复）才会真的执行，一次。模型说“同意”不算，文件里写着同意也不算。它和后台的助手是两回事：设置、对话、能用的工具都各是各的。

- 开关：后台左边这个端的「配置 → AI 助理」，管理员填模型的接口地址、密钥和型号，保存时会用这三项试一次；三项清空就是关掉。密钥只在这一页填，存的时候加密，之后不再显示。
- 函数不用为它写什么：这个端已发布的每个函数，助理都能用（有地址的，模块和草稿不算）；它对一个函数知道些什么，默认由这个端自己的模型读函数的源码写一份说明，每个版本写一次、存下来，文件改了再写，第一次用到时才写，发布时不等它。模型连不上时，先拿文件开头的注释和前几行顶着。想说得更准，就在函数文件里写 `export const assistant = { read: "GET 回答什么", change: "POST 的 body 怎么写，每种做法要哪些字段" }`，有它就用它，不给助理用的那一种写 `null`；不让助理用这个函数，写 `export const assistant = false`（比如给别的服务回调的地址）。整个端可以在 `<端>/_fn/_assistant.js` 里写 `export const about = "这个端是做什么的、里面的说法、要小心什么"`。说明写错了只会让助理笨，不会让它多出权限。助理调用时 `req.assistant` 是 `true`；它改动写进去的记录，历史里会注明是哪个会员的助理代办的。读取（GET）是试运行：函数写了什么都不留下。试运行时 `services.call` 不会真的发出去，回答 `{status: 0, trial: true}`。
- 页面自己画对话框，环境不替它画：`GET /api/v1/assistant` 回答 `{ on, id, busy, messages, steps, streaming, error, pending, weixin }`（404 是这个端没开，401 是没登录）；`messages` 是说过的话，助理的每一句除了 `text` 还有 `html`（照后台对话的规矩把 Markdown 变成安全的几种标签，页面自己定样式，不用自己解析 Markdown），`steps` 是它调过的函数；`POST /api/v1/assistant/say` 发一句话（表单的 `text` 和文件，或 JSON `{"text": "…"}`）；`new EventSource("/api/v1/assistant/events")` 每有变化就送来一份同样的状态；`pending` 不是 `null` 时，把它的 `summary` 和这次调用本身（`function`、`body` 的每个字段，`would` 是试运行的回答）都给本人看，再 `POST /api/v1/assistant/approve/<id>` 或 `/decline/<id>`；`POST …/stop` 停下，`POST …/new` 重新开始。会员接自己的微信：`POST /api/v1/assistant/weixin` 回答要画成二维码的 `qr`（和一份画好的 `svg`），`GET` 看进度（`state` 是 `none`、`waiting`、`code`、`connected` 之一，`say` 是给人看的一句话，`stage` 说得更细），手机上要数字时 `POST {"digits": "…"}`，`DELETE` 断开。在微信里，改动会连同这次调用一起问他，回复「同意」或「不要」。微信不显示 Markdown，发到微信的话（后台管理员自己连的微信也一样）会把这些标记变成好读的纯文字：标题单独一行加【】，加粗和代码的标记去掉，列表前面是 • 或序号，表格一行一条，链接写成「文字（网址）」。
- `check_end` 的结果里有 `assistant`：这个端有几个函数、助理能用几个、几个不让它用、有没有 `about`、页面有没有接 `/api/v1/assistant`、哪些声明读不了。
- 限度：一轮最多 20 次模型调用、30 次函数调用，每个会员每小时 60 轮，一次只等一件改动，等一个小时；附件和后台对话一样（每条 10 个、共 30 MB）。对话只在内存里，重启就没了（等同意的改动什么都还没做，不会留下半截）。

后台左边每个端的下面有一个**「配置」文件夹**，排在这个端的内容之后，用一条虚线和一个齿轮和内容分开：里面是这个端怎么运转要定的东西，不是它的业务内容。上面说的人员页就在这里（名字按这个端的说法起：`people_title`、`tags_title`），还有每一个标了 `config: true` 的集合：带 `single: true` 的是一张设置表（门店名称、一个开关、一个门槛），打开就是表单本身；成列表的（仓库、品类、配送范围）是一张干净的表格。这些页是后台按集合的标题和字段画出来的，没有内容页的标签页、搜索和 CSV，是/否 画成开关，几选一画成一排可点的选项。对话在搭端的时候自己判断：以后会要人来改的东西放进配置、由页面和函数去读，不写死在文件里。没有东西要配置的端没有这个文件夹。

每个集合可以设定：
- 谁能看（`read`）：`public` 所有人、`members` 登录会员、`owner` 每个会员只看自己的、`private` 只有后台和接口密钥（默认），或一句条件，比如 `record.open == true or record.owner == member.id`。条件同时是列表的过滤器：每个人的列表、总数里只有自己能看的那些。搜索不按条件过滤：用条件来读的集合，访客和会员一律搜不到（只有接口密钥搜得到），它的记录也没有自己的页面。
- 谁能从网站提交（`create`）：`none`（默认）、`members`、`public`，或一句条件，比如 `member.kind == 'student' and data.class == member.class`。提交的内容直接上线并记下提交人，后台显示“N 条新”。网站表单提交到 `POST /<集合>/new`，接口用 `POST /api/v1/content/<集合>`。
- 规则还能往别处看（读、增、改、删的规则和端的进门条件都能用）：`exists(memberships, it.member == member.id and it.org == record.org)` 是“另一个集合里有一条线上记录满足条件”，成员关系这类事就这样写；`record.article.dept` 沿单值的关联字段取对方的字段；`now`、`today` 是现在的时间和日期（UTC），和日期字段比；`record.status in ['open', 'pending']`。一条规则最多往别处看 4 次；按时间读的页面不进缓存。
- 谁能从网站修改（`update`）和删除（`delete`）已有的记录：`none`（默认）、`owner`（提交它的会员）、`members`，或一句条件，比如 `record.owner == member.id and data.status == record.status`。条件里能用 `record.字段`、`record.id`、`record.owner`、`member`（已登录）、`member.id`、`member.email`、`member.name`、`data.字段`（改完之后的样子），以及 `== != < <= > >=`、`and or not` 和括号。修改和删除直接生效，历史里留着原来的内容。还有别的线上记录关联着它、或线上页面链接着它的记录删不掉；删掉的记录，后台为它存着的草稿一起作废。接口用 `PATCH` 和 `DELETE /api/v1/content/<集合>/<编号>`。读出来的每条记录都带 `_version`（版本号，线上内容每改一次加一）和 `_updated_at`（最后修改的时间）。改的时候在内容里带上读到的 `_version`（或者用 `If-Match` 头），这期间别人改过的话，就回答 409，不会悄悄盖掉别人改的；不带就照旧，后写的算数。

会员可以带属性（`kind: teacher`、`class: 3`），由管理员在这个端的人员页里或用 `set_member_data` 设置，会员自己改不了。系统不给属性任何含义：规则里写 `member.kind`，端的进入条件写 `member.kind == 'teacher'`，页面和函数里也读得到。

小程序、手机和桌面应用没有 cookie：登录或注册时带上 `"session": "token"`，回答里就有一个令牌，之后的请求放在 `Authorization: Bearer <令牌>` 里。登录的回答里还可能有 `device`：存起来，下次登录时作为 `"device"` 一起发回来，这样即使很多人在猜同一个邮箱的密码，这次登录也不会被挡住。

`GET /api/v1/members/me` 告诉你现在登录的是谁：`{"ok": true, "member": {…}}`。没带 cookie 或令牌，或者它已经过期、已经退出，也回答 200，只是 `"member": null`：要看 `member`，不能只看状态码。（会员登录没打开时回答 404。）

会员自己管自己的账号（网页里的脚本和应用都一样，带着会员的 cookie 或令牌）：`POST /api/v1/members/logout` 退出这一处；带上 `{"everywhere": true}` 就退出所有设备（手机丢了、在别人电脑上忘了退出）。`POST /api/v1/members/password` 带 `{"password": 原密码, "new_password": 新密码}` 改密码，新密码至少 10 个字符；原密码猜错和登录输错算在一起，改完以后除了这一处，其它地方都要重新登录。

记录很多、又没人回头翻看和搜索的集合（传感器读数、日志）可以设 `history: false`（不留历史版本，也就没法恢复旧版本）和 `search: false`（不进全文搜索）：每条记录本来要存三份（记录本身、历史、搜索索引），这样只存一份。

集合还可以放进一个 `group`（网站的栏目）并设 `position`：后台导航按这个顺序排列，每个分组可以折叠。
</details>

<details>
<summary><b>通知（Webhook）</b></summary>

**设置 → 通知**（只有管理员看得到）里贴一个 Webhook 地址，勾上什么时候发：有人提交了内容、发布了修改、有新会员注册、函数里的 `notify()`、定时任务出错了（开始出错时说一次，不是每次到点都说）。它是哪一种，从地址上认：

- 飞书（`open.feishu.cn`、`open.larksuite.com`）：发一条文字消息；机器人开了“签名校验”就把密钥也填上。
- 企业微信（`qyapi.weixin.qq.com`）：发一条文字消息。
- 钉钉（`oapi.dingtalk.com`）：发一条文字消息；机器人的安全设置选了“加签”就把密钥也填上。
- Slack（`hooks.slack.com`）、Discord（`discord.com/api/webhooks/…`）、Google Chat（`chat.googleapis.com`）：发一条文字消息。
- Teams：只认「工作流」给的地址（`*.api.powerplatform.com`），发一张只有文字的卡片。旧的 Office 365 连接器地址已在 2026 年 5 月停用。
- Telegram：地址写成 `https://api.telegram.org/bot<token>/sendMessage?chat_id=<编号>`。
- Bark（`api.day.app/<key>`）、ntfy（`ntfy.sh/<主题>`）、Server酱（`sctapi.ftqq.com/<key>.send`）、PushPlus（`www.pushplus.plus/send?token=…`）：推到手机上，标题是站点名。
- 这些去处的格式都是对照各家官方文档写的，还没有用真实的机器人发过。
- 其他地址：`POST` 一个 JSON `{"event", "text", "data", "site", "at"}`，请求头有 `X-Harness-Event` 和 `X-Harness-Timestamp`；填了签名密钥，`X-Harness-Signature` 是 `sha256=` 加上 `HMAC-SHA256(密钥, "<时间戳>.<正文>")` 的十六进制。

消息先和它说的那件事一起写进数据库，再每 3 秒发一轮，每个去处一轮一条；发不出去隔 1 分钟、5 分钟各再试一次。地址存下来之后不再显示，只显示主机名。「发送测试」马上发一条并告诉你结果。
</details>

<details>
<summary><b>自己的前端读取内容</b></summary>

`GET /api/v1/content/<集合>` 返回已发布的记录，`GET /api/v1/content/<集合>/<编号>` 返回一条，按集合的“谁能看”规则。

| 参数 | 作用 |
| --- | --- |
| `字段=值` | 等于 |
| `字段__ne` `__gt` `__gte` `__lt` `__lte` `__contains` | 不等于、大于、大于等于、小于、小于等于、包含 |
| `sort=字段`、`sort=-字段` | 排序，`-` 表示倒序 |
| `limit`、`offset` | 分页，`limit` 为 1 到 100 |
| `total=false` | 不数总数：回答里只有 `more`（后面还有没有）。记录很多时列表快得多 |
| `expand=字段` | 把关联字段展开成目标记录 |

**跟着变化走。** 列表的回答里有 `cursor`。之后 `GET /api/v1/content/<集合>/changes?after=<cursor>` 回答这以后变了什么：`items` 是变过的记录现在的样子，每条一次，按最后一次变化的先后；`removed` 是删掉了的（或者不再符合其它参数的：参数像缩小列表一样缩小变化）记录编号；`cursor` 是下次从哪里接着问；`more` 说还有没有。`GET /api/v1/content/<集合>/changes/stream` 在连接开着的时候用 server-sent events 送同样的回答（`new EventSource(…)`）：第一个马上送，以后每有变化送一个，事件的 id 是它的 cursor，浏览器断了重连会从那里接着；会员退出或没了权限会收到 `error` 事件，连接结束。变化和列表一样按集合的“谁能看”规则：读规则是 `owner` 的集合，每个会员只看到自己的变化；读规则是一句条件的集合，`removed` 是 `null`（告诉他哪些没了，等于告诉他它们存在过）。变化只留 7 天，更早的 cursor 会得到 410，重读一遍列表。草稿发布以前不算变化。

只有声明了 `index` 或 `unique` 的字段能用来筛选和排序。数据多、又常常按两三个字段一起查的集合，可以在定义里加 `indexes`（比如 `[["org", "status"], ["org", "due"]]`，最多 5 个）：“org 等于某值、再按 status 筛或按 due 排”的列表就顺着它读，不用先取出一大批再排序。放进 `indexes` 的字段也能用来筛选和排序。
</details>

<details>
<summary><b>上传文件</b></summary>

`POST /api/v1/media`，multipart 表单，文件放在名为 `file` 的字段里，需要带 `write` 权限的密钥，最大 20 MB；也可以用工具 `upload_media` 以 base64 传（最大 5 MB）。支持 JPEG、PNG、GIF、WebP、PDF，按内容判断格式。文件按内容命名，存在 `/uploads/<哈希>.<扩展名>`，长期缓存；图片加上 `?w=640` 就是缩小的版本。图片存下来之前会处理（见“网站页面”里的图片一段），所以回答里除了 `path`，还有存下来的 `width`、`height` 和 `bytes`。上传的文件是公开的，不要上传需要保密的文件。

**会员的文件。** 登录的会员用 `POST /api/v1/members/upload` 上传（同样的 multipart 字段、格式和 20 MB），得到一个 `/uploads/m/` 下面的路径。这个文件是他自己的：他本人、管理员和密钥能打开，能看到引用它的线上记录的人也能打开（老师能看这份作业，就能打开作业的附件）；别人打开只会得到“文件不存在”，任何缓存都不会留下它。会员提交的内容里只能放自己的文件。每个会员最多存 200 MB，每天最多传 100 个；上传一天后还没有线上记录引用的文件会被删掉。备份里带着会员的文件，导出的静态网站里没有。
</details>

<details>
<summary><b>工具</b></summary>

| 工具 | 权限 | 作用 |
| --- | --- | --- |
| `list_collections` `get_collection` | read | 列出集合、查看定义 |
| `create_collection` `update_collection` `delete_collection` | structure | 新建、修改（字段、访问规则、网址规则 `url`、导航分组 `group` 和 `position`）、删除集合（记录保留） |
| `get_record` `query_records` `aggregate_records` `search` | read | 读记录、汇总（分组、求和、平均、最大最小）、全文搜索 |
| `create_record` `update_record` `delete_record` | write | 写记录（含网址名 `slug`） |
| `change_records` | write | 一次改很多条记录，按任何字段选：给同样的值、用脚本按每条算出新值，或者删除；一批草稿，要么全改要么不改 |
| `list_pending` `list_versions` `list_releases` | read | 待发布的改动、一样东西的历史、最近的发布 |
| `publish` | publish | 发布 |
| `schedule_publish` `cancel_schedule` / `list_schedules` | publish / read | 定时发布 |
| `restore_version` `discard_draft` `undo_release` | write | 把历史版本放回草稿、丢弃草稿（`records:<集合>` 是丢掉一整批）、撤回一整次发布 |
| `list_views` / `set_view` `delete_view` | read / structure | 后台界面 |
| `get_site_notes` / `set_site_notes` | read / structure | 给助手看的站点说明 |
| `check_page` | read | 检查草稿里的一个页面：渲染报错、死链、缺的文件、该补的东西 |
| `run_function` / `function_log` | read | 试运行草稿里的服务器端函数（不写入）；线上函数出错或写了日志的运行 |
| `list_services` | read | 管理员登记的外部服务：名字、地址、密钥怎么加、能不能签名和验签（不含密钥） |
| `list_timers` / `set_timer` `delete_timer` | read / structure | 列出定时任务和上一次运行的情况；让环境每隔几分钟或每天定点调用一个函数、停掉它 |
| `list_routines` / `set_routine` `delete_routine` | read / structure | 列出例行任务；让助手到点自己做一件事（只有管理员能设，以他的身份运行）、停掉它 |
| `list_site_files` `get_site_file` | read | 读网站文件（连同上面的手动调整） |
| `write_site_file` `edit_site_file` `delete_site_file` `upload_site_bundle` | structure | 写网站文件、只改文件里的一处、上传打包好的网站 |
| `wrap_project` / `check_end` | structure / read | 把现成的项目整个包进一个端；检查一个端还差什么才能照原样工作 |
| `get_site_settings` / `set_site_settings` | read / structure | 站点名称、语言、模板文字翻译、import map、脚本来源 |
| `translation_status` / `set_translation` | read / write | 缺翻译和过期的内容；写翻译 |
| `set_member_login` | structure | 打开或关闭会员账号 |
| `set_member_signup` | structure | 打开或关闭访客自己注册（登录不变） |
| `create_member` `set_member_password` `set_member_tags` | write | 手工建会员账号、换密码、设某个端的标签 |
| `list_ends` / `set_end` `delete_end` | read / structure | 列出端；新建、修改（标题、谁能进）、删除一个端（连同它的文件） |
| `list_members` / `set_member_status` `set_member_data` `move_member` | read / write | 列出会员；停用或恢复、设置属性、挪到别的端 |
| `upload_media` | write | 上传图片或 PDF，返回路径和存下来的宽高 |

所有密钥都能读。改结构、界面、网站文件和站点说明需要 `structure`。
</details>

<details>
<summary><b>环境变量</b></summary>

| 变量 | 默认值 | 作用 |
| --- | --- | --- |
| `HC_HOST` | `127.0.0.1` | 监听地址（Docker 镜像里是 `0.0.0.0`） |
| `HC_PORT` | `4200` | 端口 |
| `HC_DATA` | `data` | 数据目录，上传的文件也在这里（Docker 镜像里是 `/data`） |
| `HC_DB` | `<HC_DATA>/harness.db` | 分系统以前的数据目录放唯一数据库的地方；第一次启动时转成 `ledger.db` 和 `systems/site/data.db` |
| `HC_DATABASE_URL` | 不设 | 设成 `postgres://用户:密码@主机:端口/库名`，整个环境就用 Postgres，不用 SQLite 文件；要 TLS 就加 `?sslmode=verify-full`（用自己的 CA 再加 `&sslrootcert=/path/ca.crt`） |
| `HC_READERS` | 每个核一个，最多 8 个 | 除了负责写入的那一个连接，另开多少个只读的数据库连接来回答页面和接口的读取；`0` 是不开（所有请求共用那一个连接） |
| `HC_ORIGIN` | `http://127.0.0.1:<端口>` | 对外网址，必须和浏览器地址栏完全一致 |
| `HC_SITE_NAME` | `CMS Harness` | 在设置里改名之前用的站点名 |
| `HC_ADMIN_PASSWORD` | 随机 | `cms-harness admin` 用的密码 |
| `HC_TRUST_PROXY` | 不设 | 反向代理在别的机器上时设为 `1` |
| `HC_ADMIN_ORIGIN` | 不设 | 后台单独的网址（`https://admin.example.com`），或 `off` |
| `HC_END_SUBDOMAINS` | 不设 | `1`：每个端用自己的子域名；`0`：端放在网站的路径下；优先于设置里的选择 |
| `HC_TLS` | 不设 | `auto`：程序自己提供 HTTPS，证书从 Let's Encrypt 自动申请（`HC_ORIGIN` 要是 `https://…`） |
| `HC_HTTPS_PORT` `HC_HTTP_PORT` | `443` `80` | `HC_TLS=auto` 时监听的端口（在 `HC_HOST` 上，这时默认 `0.0.0.0`） |
| `HC_ACME_EMAIL` | 不设 | Let's Encrypt 有关证书的通知发到哪个邮箱 |
| `HC_ACME_DIRECTORY` `HC_ACME_ROOT` | Let's Encrypt | `staging`，或者别的 ACME 服务器和要信任的根证书 |
| `HC_FETCH_ALLOW_PRIVATE` | 不设 | 设为 `1` 时，对话读网页、通知和外部服务可以连内网地址（内网部署用） |
| `HC_SECRET_KEY` | 不设 | 32 个字节的 base64：设置里保存的密钥都用它加密（外部服务的密钥、对话模型的密钥、联网搜索的密钥、通知的地址）。不设时服务器自己在数据目录里生成 `secret.key`。几台服务器共用一个数据库时要设成同一个；搬到新服务器要带上它，不然密钥要重新填 |
| `LLM_PROVIDER` `LLM_API_KEY` `LLM_MODEL` `LLM_BASE_URL` | 不设 | 对话用的模型，优先于设置 |

用 nginx 时加上 `proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;` 和 `proxy_set_header Host $host;`，频率限制才能区分访客。Caddy 默认就会加。服务自己会压缩回答：页面、样式、脚本、JSON（接口、函数）、XML 和 SVG 超过 1 KB 的，浏览器支持就用 gzip 发出去，缓存里的页面用压缩过一次的那份。图片、字体、上传的文件、备份和后台对话的事件流原样发送。前面的反向代理不用再压缩；nginx 和 Caddy 遇到已经压缩过的回答也不会再动它。
</details>

## 🔒 安全

网站要运行不是你自己写的脚本时，先读 [SECURITY.md](SECURITY.md)：它说明什么时候该给后台单独的网址（**设置 → 后台的网址**）。防护做了什么和没做什么、服务器端函数的沙箱、通知、外部服务的密钥和上传图片的处理，也都写在那里。

## 📄 许可证

[AGPL-3.0](LICENSE)。用 CMS Harness 搭的网站、通过接口读取内容的前端、数据库里的内容，都不是它的衍生作品。只有修改了 CMS Harness 本身并对外提供服务时，才需要公开你的修改。贡献代码需要签署贡献者授权协议，见 [CONTRIBUTING.md](CONTRIBUTING.md)。

---

<p align="center">
  如果 CMS Harness 正是你想要的，点个 ⭐ 能让更多人看到它。
</p>
