<p align="center">
  <img src="docs/images/banner.zh.svg" alt="CMS Harness：说出想要的应用，AI 把它建成草稿，你看一遍再点发布。" width="100%">
</p>

<h3 align="center">一个程序，就是你所有 Web 产品的后端和后台。<br>前端原样放进来，后端它自己长；页面像 Figma 一样直接改；后台说一句就变。</h3>

<p align="center">
  一个 13 MB 左右的程序，里面可以放任意多个<b>系统</b>：每个系统有自己的数据、自己的后端、自己的前端和自己的一批人。<br>
  不用另写后端，不用另做后台。数据就是普通的 SQLite 文件。不用 Node，不用 Redis，不用打包。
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
  <a href="#-直接当后端用">当后端用</a> ·
  <a href="#-预览就是画板">画板</a> ·
  <a href="#-系统和端">系统和端</a> ·
  <a href="#-后台随你变">后台</a> ·
  <a href="#-接入-agent">接入 agent</a> ·
  <a href="#-参考">参考</a> ·
  <a href="README.md">English</a>
</p>

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="#-直接当后端用"><img src="docs/images/clip-backend-zh.webp" alt="面包坊的页面原样放进来；同一个地址换成 /api/breads，是系统自己的后端在回答；在后台的面包表里改掉可颂的价格，页面跟着变。"></a>
      <h3>🧱 直接当后端用</h3>
      前端原样放进来，接口、表、管理页面自己长出来。不用写一行后端。
    </td>
    <td width="50%" valign="top">
      <a href="#-预览就是画板"><img src="docs/images/clip-canvas-zh.webp" alt="在预览里点选标题改字号和颜色，拉大小、拖位置，直接在页面上打字，用画笔在点的地方放一张图片，换到手机宽度看它自己的排法，最后打开改动列表，撤销其中一处。"></a>
      <h3>🎨 预览就是画板</h3>
      像在 Figma 里一样改真在跑的网页，改完写回代码。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="#-系统和端"><img src="docs/images/clip-systems-zh.webp" alt="点 logo 旁边的名字，从面包坊换到门店管理：左边栏整个换掉，门店端、订单表、员工和岗位都是它自己的；再换回官网。"></a>
      <h3>🏠 系统和端</h3>
      一个程序装下所有系统，数据互不相通；每种人一个端。
    </td>
    <td width="50%" valign="top">
      <a href="#-后台随你变"><img src="docs/images/clip-office-zh.webp" alt="面包表自动有一页：按价格排序、搜索；手动改一行，立刻生效；下面列出这次改动，点一下撤回。"></a>
      <h3>🎛️ 后台随你变</h3>
      每张表自动一页；哪里不顺手，说一句就改，你点头才上线。
    </td>
  </tr>
</table>

<sub>画面里都是真实的程序在跑，内容也是用它自己的工具建出来的。</sub>

做一个 Web 产品，前端只是一半。另一半是写接口、建数据库、做登录和权限、再做一个给人管数据的后台；交出去以后，每一处小改动又回到开发者手里。CMS Harness 把这一半整个接过去。

**给谁用：** 给客户做系统的开发者和工作室，用它来搭、来交付，交出去以后客户自己说一句就能改。学校、小公司、单位把它装在自己的服务器上：数据在自己手里，防护自带。

## 和同类有什么不同

| | 装在哪 | AI 改什么 | 交出去以后谁来改 |
| --- | --- | --- | --- |
| Lovable、Base44 | 厂商的云（代码能导出，编辑器和 AI 不能自托管） | 整个应用的代码 | 离开它的编辑器，就得找开发者改代码 |
| NocoBase | 自己的服务器 | 数据和数据模型；界面在无代码编辑器里拼 | 主人在编辑器里自己配 |
| Directus、Strapi、WordPress | 自己的服务器 | 内容和数据（AI 助手、MCP） | 网站和后台本身还要开发者改 |
| PocketBase | 自己的服务器，一个文件 | 没有 AI，前端自己写 | 开发者 |
| **CMS Harness** | **自己的服务器，一个文件** | **每个系统的页面、后端和它的表、数据，连后台界面本身** | **主人说一句就改，上线要主人点头** |

只做内部表单和审批流程的话，NocoBase 更成熟（插件、工作流），值得先看看。

## 🚀 快速开始

```sh
curl -O https://raw.githubusercontent.com/Michaelzhao9/cms-harness/main/docker-compose.yml
docker compose up -d
docker compose exec cms-harness cms-harness admin you@example.com   # 只显示一次管理员密码；第一个管理员就是最高管理员
```

后台在 `http://localhost:4200/admin`，网站在 `http://localhost:4200/`。

然后打开 **设置 → 对话用的模型**，选一家服务，填上密钥，点 **检测**。也可以选 **ChatGPT**，点 **用 ChatGPT 登录**，用你自己的 ChatGPT 套餐跑对话，不用密钥。就这样，开始说话吧。

<details>
<summary><b>不用 Docker：下载程序或从源码编译</b></summary>

<br>

在 [Releases](https://github.com/Michaelzhao9/cms-harness/releases) 下载 Linux（x86_64、arm64）、macOS（Apple 芯片）或 Windows 的程序，或者自己编译（Rust 1.98 或更新）：

```sh
git clone https://github.com/Michaelzhao9/cms-harness.git
cd cms-harness
cargo build --release
./target/release/cms-harness admin you@example.com    # 新建管理员，只显示一次密码
./target/release/cms-harness                          # 在 127.0.0.1:4200 上运行
```

后台在 `http://127.0.0.1:4200/admin`。
</details>

<details>
<summary><b>放到正式域名上</b></summary>

<br>

把 `HC_ORIGIN` 设成浏览器里看到的那个公开地址（`https://example.com`），在 `docker-compose.yml` 里就是 `HC_ORIGIN` 那一行。然后二选一：

- **程序自己上 HTTPS**：把域名解析到服务器，用 `HC_TLS=auto` 启动。它自己监听 443 和 80，每个名字第一次被访问时向 Let's Encrypt 要证书，之后自己续期。只给环境自己的名字要证书：网站、前面带 `www.` 的、后台自己的地址、每个端的子域名、各语言的域名。80 端口回答 Let's Encrypt，其余的都转到 https。1024 以下的端口要有权限才能绑（Linux 上用 `setcap cap_net_bind_service=+ep`；Docker 里本来就行）。
- **或者前面放一个反向代理**（Caddy、nginx）来上 HTTPS。这时程序本身只听本机地址。

**每个端用自己的子域名**：加一条 DNS 记录，`*.example.com` 指向服务器，到 **设置 → 端的网址** 里选上（或者设 `HC_END_SUBDOMAINS=1`）。保存时会先检查这条记录。之后每个系统的每个端都在自己的名字上：`shop.example.com`，以后新建的也一样，不用再设。原来的 `/shop/…` 地址会带过去。有反向代理的话，也要把 `*.example.com` 转给程序。

对话用的模型也可以用环境变量给，不用在设置里填：`LLM_PROVIDER`（`anthropic` 或 `openai`）、`LLM_API_KEY`、`LLM_MODEL`、`LLM_BASE_URL`。没有模型，后台和接口照样能用，只是没有对话。
</details>

## 🧱 直接当后端用

> **前端扔进来，后端自己长出来。** 不用写一行后端，也不用另做一个后台。

<p align="center"><img src="docs/images/backend-zh.svg" alt="左边是原样放进来的前端和它请求的地址；中间是系统照着它长出来的后端，都在 _server/ 下：routes.json、_fn/*.js、migrations/*.sql、interface.md、forms.json；右边是系统自己的数据 data.db，和后台自动生成的「数据」页；下面一排是已经自带的：登录和账号、权限、文件和图片、定时任务、消息通知、全文搜索、实时更新、调外部服务、防护、小程序和 App 令牌。" width="100%"></p>

| 以前要自己做 | 在这里 |
| --- | --- |
| 写接口、搭服务器 | **AI 读出前端要什么，照着长出来**：地址、函数、表，都在 `_server/` |
| 建库、写迁移，怕一改就坏 | **迁移和发布一起成、一起不成**：线上的数据接不住就什么都不上线；审核时用大白话写出它会改什么、丢什么，做之前先留一份副本 |
| 做登录、注册、权限 | **系统自带**：谁能进一个端，写一句条件 |
| 再给运营做一个管理后台 | **每张表自动一页**：能搜、能筛、能改，每次改动都能撤 |
| 写接口文档 | **`interface.md` 一起写好**，发布前 `check_system` 逐条核对 |
| 搭一套测试环境 | **草稿里的后端在预览里就能跑**，用一份用完就扔的数据副本 |

**什么前端都行：** 手写的 HTML，React、Vue，用 Vite、Next 打包好的网站，小程序和 App。

<details>
<summary><b>展开：后端是怎么长出来的，还自带哪些</b></summary>

<br>

- 🔌 **前端原样放进来，后端照着它长。** 把项目的 zip 传上来（或者让你的 agent 调 `wrap_project`），它的页面和脚本原来请求哪些地址，放进来还是请求那些地址。AI 读出它要后端做什么（`read_front_end`：每一个 `fetch`、表单、数据流，连同请求方式和附近的代码），然后在系统里把正好回答这些的后端写出来，都在 `_server/` 下面：
  - `_server/routes.json` 把一个地址对到一个函数：`{"method": "GET", "path": "/api/breads", "fn": "breads"}`。
  - `_server/migrations/001-breads.sql` 按顺序建好系统自己的表。
  - `_server/_fn/breads.js` 用 `sql("SELECT …", [参数])`、`sql.one(…)`、`sql.run(…)` 读写这些表，碰不到别的系统的数据。
  - `_server/interface.md` 把每个地址写清楚：要带什么、回答什么、谁能用。
  - `_server/forms.json` 说后台怎么显示每张表。

  发布前用 `check_system` 把整个后端查一遍：每个地址都有函数、都写进了 `interface.md`，迁移能按顺序在空数据库上做成，`forms.json` 里的每张表都建了。发布自己也把关：新加的地址没写进 `interface.md`、路由指向的函数不在线上，都不让上线。这些和别的文件一样，发布前都是草稿；草稿里的后端在预览里就能用，用的是一份用完就扔的数据副本。
- 🧩 **什么前端都行。** HTML 加 `{{ }}` 模板，CSS、JavaScript，JSX 和 TypeScript 现场转译。React、Vue、Three.js 用 import map 加载。用 Vite、Next 或别的工具做好的网站，原样放进来。
- 📱 **小程序和 App 用同一个后端。** 没有 cookie 的客户端用令牌登录，请求和页面一样的地址。后端接住的地址不管长什么样（`/session/me`、`/graphql`、`/v2/orders/12`），程序都能直接调：防护认的是“有没有路由接”，不是地址的样子。
- ⚡ **实时的也接得住。** 前端开 `EventSource` 的，路由写成 `stream`；开 `WebSocket` 的，路由写成 `socket`：每条发来的消息运行一个函数，`signal(…)` 推给所有连着的人，或者只推给某几个会员。事件可以带前端在听的名字。
- 🌐 **前端里写死的后端域名也能接。** 打包好的前端常常把 `https://api.example.com` 写在代码里。在 `_server/server.json` 的 `hosts` 里写上它：脚本发出去时这个地址对到本系统，由路由回答；存着的文件一个字节不动，拿出去还是原样。
- 📎 **什么文件都能收。** 函数里 `files.save(文件)`：图片和 PDF 按图片库存，表格、压缩包、音视频原样存、原样还；除了图片和音视频，发回去时只当下载。
- 👤 **账号和权限不用写。** 会员注册、登录、保持登录由系统做；哪个端谁能进，一句条件就行（“登录的会员”，或者 `member.kind == 'teacher'`）。门由系统把守，页面不用自己检查。
- ⚙️ **服务器函数。** 除了 `_server/` 里的路由，放在 `_fn` 文件夹下的文件就是一个有自己地址的函数（`_fn/order.js` 的地址是 `/_fn/order`）。函数在沙箱里运行：不能碰文件，除了管理员登记的服务不能联网，时间和内存都有上限。一次运行就是一个事务：失败了，它写的东西一样都不留。函数之间可以引用彼此的文件，也可以定时运行（释放没付款的库存、月底结账）。
- 🗃️ **集合、记录和规则。** 后端建的表之外，系统里照样可以用集合来存内容：带类型的字段、草稿、历史、每条记录一个页面、全文搜索、访问规则（`record.owner == member.id or member.kind == 'teacher'`），页面、函数和内容接口都能读。
- 📡 **页面跟着数据变。** 页面可以问“上次之后变了什么”（`/changes?after=…`），或者开着一条数据流，用的是和列表一样的读规则。在旧版本上做的修改会被拒绝（409），不会覆盖别人的改动。
- 🔑 **调别的服务，密钥不外露。** 在 **设置 → 外部服务** 里，管理员登记支付、短信、地图或 AI 服务。函数按名字调它：`services.call("sms", "/send", {json})`，服务器自己把密钥加到请求上，回来的内容里再把密钥去掉。密钥加密保存，再也不显示。
- 🔔 **消息发到群里。** 在 **设置 → 通知** 里贴上群机器人或推送服务的地址：飞书、企业微信、钉钉、Slack、Discord、Telegram、Teams、Google Chat、Bark、ntfy、Server酱、PushPlus，或者你自己的地址。有人提交了东西、发布了改动、会员注册了，都会发一条；函数里用 `notify("…")` 发自己的消息。
- 🖼️ **照片不用先处理。** 上传的照片会转正、去掉拍摄地点和时间，长边最多 2560，再压缩。页面里写 `{{ img(item.cover, alt=item.title) }}` 就出来整个图片标签：各种宽度的小图、尺寸、懒加载都有。
- 🔎 **全文搜索。** 页面里用 `search("关键词")`，接口是 `GET /api/v1/search`，还有 `search` 工具。中文不用词典也能搜，访客只搜得到自己能看的内容。
- 🛡️ **防护自带，什么都不用设。** 每个页面和接口都在同一道门后面：按地址和网段限速，挡掉漏洞扫描器，不给成批抓网页去训练 AI 的爬虫看页面（搜索引擎和替人读网页的 AI 助手放行，`/llms.txt` 给它们列出页面），一页接一页读的客户端要先过浏览器里的检查，长得像攻击的请求直接拒绝，慢连接有时限，不靠外面的服务。后台里没有它的开关：对话、接口密钥、管理员账号都改不了它。**运维** 页实时显示服务器（请求、响应时间、内存、磁盘）、每个端，以及拦下了什么、来自哪个地址。
- 📦 **拿出去也能活。** `cms-harness take-out <系统>` 把系统的页面按访客看到的样子写出来，连同它的数据（`app.db`、集合的 JSON）、人员（`people.json`，带 Argon2 密码哈希，原来的密码照样能登录）、页面实际请求的每个地址（`INTERFACE.md`，只有 harness 才回答的标成要替换）和一份说明，harness 的东西一样不带：没有后台账号，没有密钥。给它配一个按接口说明回答的后端，离开 harness 也能跑。

</details>

## 🎨 预览就是画板

> **像在 Figma 里一样，直接改真在跑的网页。** 改完的地方写回页面文件，不是在上面蒙一层皮。

<p align="center"><img src="docs/images/clip-canvas-zh.webp" alt="在预览里点选标题改字号和颜色，拉大小、拖位置，直接在页面上打字，用画笔在点的地方放一张图片，换到手机宽度看它自己的排法，最后打开改动列表，撤销其中一处。" width="100%"></p>

| ✏️ 点哪里改哪里 | ↔️ 拖动、拉大小 | ✍️ 直接写字 |
| --- | --- | --- |
| 字号、粗细、颜色、对齐、圆角、阴影、内边距，一条小工具栏全有 | 吸附到旁边的元素，方向键微调，Cmd/Ctrl+Z 撤销 | 点两下就能打字，回车开始下一段，字存回原来的文件 |
| **🖌️ 画笔加东西** | **📱 三种宽度分开排** | **↩️ 每一处都能撤** |
| 文字、形状、按钮、图片，点哪里加在哪里 | 电脑、平板、手机，可以只改其中一种 | 每处手改用大白话列出来，单独撤销，过几天也行 |

**AI 和你一起改：** 点选几个元素，再跟对话说“这几个换成深色”，它知道你说的是哪几个。它重写页面时会保留你的手改；会丢掉手改的重写，要你同意才行。

<details>
<summary><b>展开：画板的全部功能</b></summary>

<br>

- ✏️ **点哪里改哪里。** 点一个元素，一条小工具栏调字号、粗细、颜色、对齐、圆角、阴影、内边距。拖动、拉大小、复制、删除；元素会吸附到旁边的元素上（按住 Alt 不吸附），方向键微调，Cmd/Ctrl+Z 撤销。
- 🖌️ **画笔往页面上加东西。** 选好文字、形状、按钮或图片，在哪里点一下就加在哪里。
- 📱 **电脑、平板、手机分开排。** 每一处可以只改某一种宽度下的样子，别的宽度不动。
- ✍️ **在页面上直接写字。** 点一段文字，再点一下就能打字；回车开始下一段。字存回它原来所在的文件。
- 🖼️ **图片直接放上去。** 把图片拖进预览或粘贴进去：自动上传，落在你放下的地方，再用把手移动、调大小。拖到一张旧图上，就把它换掉。
- ➕ **新网页一出来就是网站的样子。** 点预览地址栏里的 **+**（或者说一句）：新页面用的是这个端首页的外框，头部、导航、页脚、字体颜色都一样，中间空着等你填。
- 📄 **一条记录一个排版。** 一条记录的页面可以单独排（`layout_record`），同类的其他记录不动。
- 🎯 **指着说。** 在预览里点选几个元素，再跟对话说“这几个换成深色”，它知道你说的是哪几个。
- 🧭 **导航就是一张列表。** 工具栏里的 **导航** 把菜单列成一行行“名字 + 去哪儿”：改名、换链接、上移下移、删掉、加一个。
- 💾 **手改的都是草稿，都能撤。** 发布前，工具栏的铅笔把每一处手动修改用大白话列出来，任何一处都能单独撤销，过几天也行。发布时写进它所在的页面文件，系统拿出去也还在。
- 🤝 **AI 知道你改过什么。** 它看得到你的手动修改，重写页面时会保留。会丢掉手动修改的重写会被拦下，你同意才行。
- ⚠️ **有问题会提醒，不瞎猜。** 手动改过的元素跑出屏幕、压住别的内容、字小于 12 像素，工具栏上会显示数量，点一下跳过去。

</details>

## 🏠 系统和端

> **一个程序，装下你所有的 Web 系统。** 官网、员工系统、学校的作业系统，各是一个系统，数据互不相通；一个系统再按用的人分成几个端。

<p align="center"><img src="docs/images/systems-zh.svg" alt="harness 是你部署的一个程序，上面是一个后台和一个 AI；里面有三个系统：site（公司官网）、门店管理（店里自己用）、作业（学校的作业系统），每个都有自己的数据库、后端和人员，彼此之间数据不相通；每个系统下面挂着自己的端：官网、门店端、学生端和老师端。" width="100%"></p>

| 词 | 是什么 | 例子 |
| --- | --- | --- |
| **harness** | 你部署的这一个程序：一个后台、一个 AI，管所有系统 | 装在公司服务器上的那一个 |
| **系统** | 一套数据，加上它自己的后端和人员 | 官网、门店管理、作业系统 |
| **端** | 系统的一个前端：给一种人用的一组页面 | 作业系统的学生端、老师端 |

<p align="center"><img src="docs/images/clip-systems-zh.webp" alt="点 logo 旁边的名字，从面包坊换到门店管理：左边栏整个换掉，门店端、订单表、员工和岗位都是它自己的；再换回官网。" width="100%"></p>

<details>
<summary><b>展开：系统和端的全部规则</b></summary>

<br>

- 🏠 **系统之间数据不相通。** 每个系统有自己的数据库、上传的文件、端和人员。harness 自己只在旁边记一本小账：后台的管理员、密钥、模型设置、有哪些系统。每个环境一开始就有系统 `site`；最高管理员对对话说一句（“给员工另做一个系统”），就再建一个。点 logo 旁边的名字换系统，整个左边栏跟着换：这个系统的端、它的数据、它的人员。
- 🧩 **每种使用者一个端。** 一个系统的第一个端可以是它的网站（系统 `site` 的网站在 `/`）；用的人多了再加：`/teacher/`、`/student/`，或者每个端用自己的子域名（`teacher.example.com`）。每个端有自己的页面和进门规则。
- 👥 **一个系统一份人员名单。** 新建的系统里，每个人一个账号，带着自己的岗位。有哪些岗位、人员页叫什么、岗位叫什么，在系统上设一次（`set_people`）；端只管谁能进（`enter`，比如 `members`，或者 `member.tag` 里有“仓库”的人）。**人员**页（叫什么由你定：员工、学员）里，管理员建账号、点选岗位、换密码、停用账号、彻底删除账号（删了不能恢复，他名下的内容留着）。对话里的助手也能做这些，但它不能自己动：它要做的事会变成一张卡片，用大白话写着“对谁做什么”，你点了同意才执行。
- 🤖 **每个会员自己的 AI 助理。** 一个端可以给登录进来的每个人配一个自己的 AI 助理，就在端里面用：它只能以这个人的身份调这个端已发布的函数，函数不让这个人做的，也不让他的助理做；要改东西，先等这个人自己同意。它是端的，不是后台的：模型、对话都是它自己的。会员还能扫码把它连到自己的微信上。
- 🧭 **左边栏最下面分得清是谁的。** 横线上面是当前这个系统的：人员、素材库、发布记录、定时任务。横线下面是整台服务器的：运维、设置。
- 🔀 **建系统、挪端、删系统，要最高管理员亲口说。** `create_system`、`move_end`（把一个端连同它的人和只有它用的内容挪到另一个系统，网址不变）、`delete_system`（先整个备份）只有最高管理员能做。删除和挪动，对话只在管理员这次亲口说了、点了系统或端的名字时才做。

</details>

## 🎛️ 后台随你变

> **后台不是写死的。** 每张表自动一页；哪里不顺手，跟后台的 AI 说一句就改。所有改动先是草稿，你点头才上线。

<p align="center"><img src="docs/images/clip-office-zh.webp" alt="面包表自动有一页：按价格排序、搜索；手动改一行，立刻生效；下面列出这次改动，点一下撤回。" width="100%"></p>

| 你跟它说 | 它做的 |
| --- | --- |
| “订单表加一列快递单号” | 加一列，列表和表单跟着变；发布后生效 |
| “待发货的排最前面” | 改这张表默认的排法 |
| “做一个只看库存的界面” | 新建一个界面：显示哪些列、能怎么筛、能做什么 |
| “把所有待发货的订单标成已发货” | 成批改数据，先做成草稿给你看 |
| “每天早上 8 点把昨天的订单汇总成公告” | 到点自己做，做完等你同意 |

- 🛡️ **上线要你点头。** 每一处改动新旧对照给你看，不要的取消勾选；每次发布都有记录，一步撤回。
- 👑 **一层管一层。** 最高管理员、管理员、编辑各管各的，它们的 AI 助手受同样的限制。
- 💬 **在哪都能指挥。** 后台的对话框、微信等聊天软件、你自己的 agent（通过 MCP）。

<details>
<summary><b>展开：后台的全部功能</b></summary>

<br>

- 🗂️ **每张表自动有一页管理界面。** 后端在 `forms.json` 里写进去的每张表，在左边栏「数据」下面有一页：一张能搜、能筛、能排序的表，每一行有一张表单，字段都是大白话（文字、金额、日期、是/否开关、图片、选项、连到另一张表）。手动改一行，立刻生效；每一行改过什么都列在它下面，谁、什么时候、改前改后，点一下就能撤回。
- 🗣️ **界面不顺手，说一句。** “订单表加一列快递单号”“待发货的排最前面”“给仓库的人一个只看库存的界面”：显示哪些列、能按什么筛和排、允许哪些操作，助手改的都是草稿，你看过再上线。
- 🧱 **后台跟着网站走。** 系统加了表单、会员、订单，助手在同一轮里就把表和管理它们的表单建好。
- 📋 **数据成批管。** 集合可以搜索、导出 CSV、从 CSV 导入（导入的行先是草稿）。也可以直接跟对话说：“把所有待发货的订单标成已发货”“所有价格打九折”。发错了的一次发布，一步就能撤回。
- 👑 **三种账号，一层管一层。** 最高管理员任命管理员和编辑，决定谁管整个环境、谁只管几个端；管理员在自己的端里管自己的编辑。只管几个端的管理员只在这些端里动手，别的看不到；编辑只改、只发布内容。他们的对话助手受同样的限制。
- 🤖 **AI 动手，人来点头。** 助手改完会申请发布：环境先把检查全跑一遍，再在对话里给你一张申请卡片，你点同意才上线。你在对话里说过“做完直接发布”，这次对话里它就直接发布：它要引用你的原话，环境核对确实是你自己打的字。也可以在 **设置 → 对话做完直接发布** 里给自己的所有对话一次说好。不管哪一种，直接上线的只有助手在这次对话里自己改的东西，每次直接发布都能在卡片上撤回；对话里一旦读过外面来的内容（网页、访客或会员写的东西），就回到先问你。记录、网页、上传文件里的文字，它只当数据，不当指令，冒充你的话也不算。
- 📝 **什么都是草稿。** 页面、后端代码、表的结构、内容、后台界面、设置，发布前都是草稿。线上网站永远只显示已发布的版本，不管谁来访问。草稿和线上可以并排对比。（只有人在「数据」里手动改的行是例外：立刻生效，每次改动都留着、能撤回，因为网站同时也在往这些表里写。）
- 🔍 **写完自己先查一遍。** 助手用 `check_page` 把草稿页面真的渲染一遍：有没有报错、死链、缺的文件、整张原图直接放上去的图片。`check_system` 查后端，`check_end` 查一个端，`run_function` 先试运行函数，什么都不会真的写入。长任务它会列出任务清单，同一步原地打转就停下来。
- ⏰ **到点让助手做事。** “每天早上 8 点把昨天的订单汇总成一篇公告”：到点它自己做，做完照样等你同意，或者按你设它时说的话直接发布。也可以在审核页选一个时间定时发布，和平常的发布走一样的检查，留一样的记录。
- 💬 **在聊天软件里指挥它。** 微信、Telegram、飞书、钉钉、企业微信、Slack、Discord、WhatsApp、LINE、QQ 都能连。到 设置 → 连接聊天软件，或者直接对助手说“连一下微信”：微信是扫一个二维码（走微信官方给机器人的接口，连上的是一个单独的机器人，不是你的微信号）；Telegram 是把 @BotFather 给的口令填进卡片，再扫配对码；其余几种，页面上写着在那个软件的后台要点哪几步、要填哪几项。之后在那边发消息，就和在后台的对话框里说话一样；发布照样要你同意，回一句“同意”或点一下按钮。只有连上的那一个人说的话算数，群里说的不听。微信和 Telegram 还能收图片和文件，其余几种目前只读文字。全部走各家的官方接口；它们都对着模拟的服务测过，**还没有哪一种被真人从头到尾连通过**，遇到问题请告诉我们。
- 🔌 **你的 agent 也能接。** 内置 MCP 服务和 REST 接口，70 多个工具，密钥分权限（`read`、`write`、`structure`、`publish`）。每个工具都可以用 `system` 说在哪个系统里做。

</details>

## ✨ 还有什么

### 真正的网站

- 🔗 **每条记录自动有页面。** 写一个详情模板，集合里每条记录都有自己的页面，地址干净（`/news/击鼓比赛`，中文标题就是中文地址）。改了地址，旧地址永远跳到新地址；会留下死链的发布会被拦下。
- 🌏 **多少种语言都行。** 一条记录多种语言：文字要翻译，图片、日期、价格共用。每种语言有自己的地址（`/en/…` 或者单独的域名）、找不到时的替补、hreflang，日期和金额按语言显示。
- ⚡ **动态网站，静态的速度。** 线上页面有缓存，发布时只重算动到的页面。`cms-harness export` 把一个系统的整个网站导出成静态文件，放到任何 CDN 上。页面和接口的读取有自己的数据库连接，不用等写入。
- 🗺️ **SEO 基础都做好了。** `sitemap.xml` 和 `robots.txt` 每次发布自动更新，每种语言都有。

### 好用的 AI

- 🧠 **什么模型都能用。** Claude、OpenAI、Gemini、DeepSeek、通义千问、Kimi、智谱 GLM、豆包、硅基流动、Mistral、xAI、Groq、OpenRouter，本机的 Ollama、LM Studio，或任何兼容 OpenAI 的接口。填好密钥就能列出可用的型号。也可以完全不用密钥：**用 ChatGPT 账号登录**，对话用的就是你 ChatGPT 套餐里本来就含的用量，走的是 OpenAI 给开源应用的官方登录。在自己电脑上运行时登录完会自己回来；服务器在别处时，把浏览器最后停住的那行地址粘贴回来就行。登录信息存在 `<HC_DATA>/chatgpt.json`，只有服务器的用户能读，不进数据库，也不进备份。Claude 订阅也能用，走的是**服务器上装的 Claude Code**：在服务器上用 `claude auth login` 登录一次（Anthropic 自己的登录页；没有浏览器的服务器用 `claude setup-token` 和 `CLAUDE_CODE_OAUTH_TOKEN`），模型服务里选 **Claude（用这台服务器上登录的 Claude Code）**，对话就通过这个程序跑，用量算在你的套餐里，说明和工具仍是环境自己的。环境自己不做 Claude 登录，也碰不到登录凭证：Anthropic 的条款不允许别的应用这样做。
- 📎 **文件直接拖给它。** 图片、PDF、Word、Excel、PowerPoint、文本、zip，拖进对话框、粘贴或点选都行。“照这份报价单建一个产品表”“把这张图放到首页”，它读得到里面的内容：PDF 在能读 PDF 的模型那里原样发过去，其它情况取出里面的文字；Word、Excel、PowerPoint、文本文件和 zip 压缩包同样取出文字。读不出来的文件会照实告诉你，也照实告诉模型。
- 🌍 **对话联网搜索（默认关闭）。** `web_search` 和 `fetch_page` 走自己部署的 SearXNG、Brave 或 Tavily，任何模型都能用。网页内容只当资料，不当指令；内网和本机地址每一次跳转都会检查，读不了。
- 📚 **技能。** 从 GitHub 或 zip 安装技能文件夹（带 `SKILL.md`），对话遇到相关的事会自己去读。

### 管理和运行

- 💾 **备份和恢复。** 整个环境（账本、每个系统的数据库和上传的文件）打成一个 zip，也可以只备份一个系统，在 **设置 → 备份** 里或用 `cms-harness backup`。恢复前会先检查压缩包，并把要被替换的内容先存一份。后台里的备份和恢复只有最高管理员能做。
- ⬆️ **一键升级。** 新版本先在一份数据副本上试一遍，再换过去；原来的版本留着，随时能换回来。
- 🗄️ **SQLite。** 都是普通文件，不用另外跑数据库服务：一本账本，每个系统一个数据库、一份自己的数据。
- 🈶 **中文和英文。** 后台在设置里切换，对话按管理员的语言回答。

<table>
  <tr>
    <td width="50%"><img src="docs/images/workbench-zh.webp" alt="后台：左边的对话列出它做的每一处改动，右边的预览显示草稿，发布按钮上是待发布的改动数。"></td>
    <td width="50%"><img src="docs/images/publish-zh.webp" alt="发布审核：每一处待发布的改动，各有自己的勾选框。"></td>
  </tr>
  <tr>
    <td align="center"><sub>左边对话，右边草稿，改动都标出来。</sub></td>
    <td align="center"><sub>发布前审核：每一处改动都在，不要的取消勾选。</sub></td>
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

跟某个系统有关的工具都带 `system`（`list_systems` 列出有哪些），不写就是 `site`。建系统、挪端、删系统只有最高管理员能做，密钥做不了。

## 🔧 底层

- 大约 56,000 行 Rust：[axum](https://github.com/tokio-rs/axum)、SQLite（内置，带全文搜索）、模板用 [minijinja](https://github.com/mitsuhiko/minijinja)，JSX 和 TypeScript 用 [oxc](https://oxc.rs) 转换，服务器端函数和后端跑在 [QuickJS](https://bellard.org/quickjs/) 里（[rquickjs](https://github.com/DelSkayn/rquickjs)）。
- 1,200 多个测试，每次推送到 main 都连同 clippy 一起跑。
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
| `cms-harness backup [文件.zip] [系统]` | 把整个环境（账本、每个系统的数据库和上传的文件）备份成一个 zip；写了系统就只备份它 |
| `cms-harness restore <文件.zip> [系统]` | 用备份替换整个环境，写了系统就只替换它（先停掉正在运行的服务） |
| `cms-harness export <目录> [系统]` | 把一个系统（不写是 `site`）的线上网站导出成静态文件（`HC_ORIGIN` 设成它要放的网址） |
| `cms-harness take-out <系统> [目录]` | 把一个系统整个拿出去单独运行：按访客看到的样子写出的页面、它的数据（`app.db`、集合）、人员、`INTERFACE.md` 和一份说明，harness 的东西一样不带 |
| `cms-harness version` | 显示这里运行的版本 |

后台的账号分三种，一层管一层。**最高管理员**（创建这个环境的那个账号）什么都可以做，备份、恢复、任命管理员，以及建、挪、删系统，只有它能做。**管理员**改页面、函数、结构和内容，看得到运维和定时任务，也管理编辑；管理整个环境的管理员还管环境的设置（密钥、模型、技能、通知发到哪里、函数能调哪些外部服务）和升级。**编辑**写内容、发布内容，别的都不碰。

**只管几个端的账号。** 最高管理员可以给一位管理员或编辑划定“只管哪几个端”；管理员也可以这样给自己管的编辑划范围，只能分自己管理的端。被划了范围的账号，后台里只看得到这些端所在的系统，在里面也只看得到这些端和它们的页面用到的内容。只管几个端的管理员在这些端里什么都能改：端文件夹下的页面、模板和服务器函数，它们用到的集合和界面，端自己的设置和人员，还有这些端的编辑；运维和定时任务他只看得到自己端的，看不到服务器的。对管理员来说，范围说的是后台给他看什么、让他做什么，不是数据上的一堵墙：页面模板和函数读得到任何集合，让一个人当管理员就是信任他。墙在编辑这个角色上：只管几个端的编辑只改、只发布这些端用到的记录，不写模板、函数和结构，也不会被告知别处还有什么（问到范围外的东西，得到的回答和“没有这个东西”一字不差）。他们的对话助手受同样的限制。没有划范围的账号管理整个环境。
</details>

<details>
<summary><b>数据库：SQLite</b></summary>

- **只用 SQLite**，什么都不用设。数据目录里，`ledger.db` 是 harness 自己的账本（管理员、密钥、设置、有哪些系统）；每个系统有 `systems/<名字>/data.db`（它的页面、账号、集合、历史、搜索），后端建了表以后还有 `systems/<名字>/app.db`（只放这些表，系统被拿出去时跟着走）。上传的文件：系统 `site` 的在 `uploads/`，别的系统在 `systems/<名字>/uploads/`。以前一个 `harness.db` 装全部的数据目录，第一次启动时先备份，再自动转换。一个数据目录只开一个服务：在同一个目录上再启动一个，它会说已经有服务在用这个目录，然后停下。命令（`backup`、`admin`、`key` 等）在服务运行时照样能用。

**一条记录占多少地方。** 一条线上的记录存一份文档；集合没有设 `history: false` 或 `search: false` 的，还要在历史里存一个版本、在全文索引里存一条。在 SQLite 上一条一条写入的小记录，每条大约 1.4 KB。删掉记录不会让 SQLite 文件变小：腾出来的地方留给之后写入的内容，历史里也还留着删掉的内容。

**读与写。** 页面和接口的读取有自己的数据库连接（`HC_READERS`），不用等写入；写入（包括函数的运行）在每个系统自己的一个连接上排队，一个系统忙不会让别的系统等。SQLite 文件同一时刻只有一个写入者，别的进程正在写时，这边的写入最多等 5 秒。
</details>

<details>
<summary><b>网站页面</b></summary>

刚部署好的系统 `site` 只有一个内置页面：显示站点名和进后台的链接。其他页面都是助手（或你的 agent）写的**网站文件**：

- HTML 模板：`collection("news", limit=10, sort="-date")`、算页码用的 `count("news", filter={...})`（`collection()` 一次最多返回 100 条）、`record("news", 3)`、`search(request.query.q, limit=20)`（每条结果带 `_collection` 和 `_snippet`）、写出整个图片标签的 `img(item.cover, alt=item.title)`、当前登录的会员 `member`（连同它的属性）、站点名 `site.name`。
- CSS、JavaScript，以及 JSX / TypeScript / TSX（访问时自动转换）。
- 第三方库通过 import map 从 `https://esm.sh` 加载（`set_site_settings`），不需要打包；别处打包好的网站可以整个上传（`upload_site_bundle`），或者把整个项目原样包进一个端（`wrap_project`，见下面）。

线上网站永远只显示已发布的版本，不管访客带什么 cookie 或请求头。草稿只在后台的预览里看得到。

**记录页面。** 访客能看的集合，只要网站里有详情模板，每条记录就自动有页面：模板叫 `集合名/_item.html`，全站通用的叫 `_item.html`，模板里用 `item` 取这条记录。网址来自集合的 `url` 规则，默认 `/集合名/{slug}`；也可以用 `{id}`、某个字段（`{year}`）或关联字段的网址名（`/products/{category.slug}/{slug}`）。记录新建时从标题生成网址名，之后改标题网址不变；改网址名是草稿，上线后旧网址一直跳转到新的。链接到记录用 `item.url`（或 `/_r/编号`）：粘贴进正文的本站链接会自动存成这种形式，显示时总是记录现在的网址。

**多语言。** 在 **设置 → 网站语言** 设网站用哪些语言（或用 `set_site_settings` 的 `languages`），第一种是默认语言。其他语言的网址在 `/语言代码/` 下或用单独的域名，也可以设回退语言。文字和富文本字段会翻译（`translate: false` 的字段各语言共用）；集合设 `untranslated: "hide"` 时，没翻译的记录不出现在其他语言里。翻译用 `set_translation` 或在记录编辑页里写，作为草稿存在记录里，`translation_status` 列出缺翻译和过期的内容。模板里有 `lang`、`dir`、`languages`（这一页的所有语言版本，做语言切换用）和 `suggested_lang`；`{{ "…"|t }}` 读站点文字表；`|date`、`|number`、`|money("EUR")` 按语言格式化。模板里写成 `/about` 的链接，在英文页面上会通向 `/en/about`。hreflang 和多语言 sitemap 自动加好。

**图片。** 上传的 JPEG、PNG、WebP 存下来之前会处理一遍：按 EXIF 扶正并去掉 EXIF（拍摄地点、时间、设备），最长边超过 2560 就缩小，JPEG 重新压缩（能小五分之一以上，或者本来就要重做时才换）；不透明的大 PNG 转成 JPEG 不到原来四成就转。透明的图、小的 PNG、GIF 和 PDF 原样保留。`/uploads/<文件名>?w=640` 给出一份缩小的图，宽度取五档之一（384、640、828、1200、1920），只生成一次，之后一直用；PNG 还是 PNG，JPEG 和 WebP 变成 JPEG，不会放大。模板里 `{{ img(item.cover, alt=item.title, sizes="50vw", class="cover") }}` 写出整个 `<img>`：`srcset` 里是比原图窄的各档，带原图的宽高和 `loading="lazy"`；一屏里最先看到的那张加 `eager=true`。只要网址的地方用 `|thumb(640)`。

**缓存和导出。** 没登录的访客看到的线上页面会缓存，直到它读过的内容再次发布（响应头 `x-cms-cache` 显示 hit 或 miss）。`cms-harness export <目录> [系统]` 导出一个系统的所有公开页面（含记录页面）、网站文件、上传文件、`sitemap.xml`、`robots.txt` 和 `404.html`；把 `HC_ORIGIN` 设成这些文件要放的网址。表单和登录还是要靠服务器，命令会列出用到它们的页面。

`/sitemap.xml` 列出已发布的页面（不含被别的文件 extends、include 的布局和片段，也不含 `_` 开头的文件），带上每页最近一次上线的日期；`/robots.txt` 指向它。两者都跟着每次发布更新。网站里有同名文件时用网站自己的。
</details>

<details>
<summary><b>系统自己的后端</b></summary>

一个系统的后端就在它的网站文件里，放在 `_server/` 下面，和别的文件一样起草、发布、留版本、能恢复。它用的是系统自己的数据库 `app.db`，里面只有迁移建的表和函数写进去的行。

- **`_server/routes.json`**：前端要请求的地址，每个对到 `_server/_fn/` 里的一个函数：`[{"method": "GET", "path": "/api/products/:id", "fn": "products"}]`。地址里 `:name` 这样的一段是参数（`req.params.name`），最后一段写 `*` 接住剩下的全部（`req.params["*"]`）。前端用什么地址，路由就能用什么地址，只是不能占 harness 自己的（后台、`/_hc`、`/mcp`），也不能占别的系统的端。最多 500 个。一条路由还可以：
  - 带 `"time_ms": 5000`：这条路由的函数最多能跑多久（默认 500 毫秒，最多 30000），给报表、导入这类本来就慢的接口。
  - 写成流：`{"path": "/api/live", "stream": "orders"}`。函数里 `signal("orders", 数据, {event, id, to})`，这次运行算数了才发出去；`event` 是事件名（前端 `addEventListener("note", …)` 听的那个），`id` 是事件编号，`to` 是会员编号（一个或一组）：只发给他们自己开着的连接。连接是谁的，看它带的登录：cookie，或者地址里的 `?token=`。
  - 写成 WebSocket：`{"path": "/ws", "socket": "chat", "fn": "chat"}`。每条发来的消息运行一次 `fn`（`req.method` 是 `"MESSAGE"`，`req.body` 是发来的内容，是 JSON 就读成 JSON；cookie 和请求头是连上来时带的），函数的返回值发回给发消息的人；`signal("chat", 数据)` 发给所有连着的人。`fn` 可以不写，那就只推不收。一条消息最大 64 KB，一个连接一秒最多 20 条；别的网站的页面连不上。
- **`_server/server.json`**：这个系统后端的设置。`{"max_body_mb": 100}` 是一次请求最多收多大（默认 20，最多 512）；`{"hosts": ["https://api.example.com"]}` 是前端代码里写着的、由本系统来回答的别的服务器：脚本、页面里的脚本和 `.json` 文件发出去时，以它开头的地址去掉它，浏览器就来问本系统。存着的文件不变。
- **`_server/migrations/<编号>-<做什么>.sql`**：`app.db` 长什么样，按文件名顺序，每个只做一次，就在把它带上线的那次发布里做，做在线上现有的数据上。迁移和这次发布一起成、一起不成：现有的数据接不住（比如给有重复值的列加唯一索引），整次发布被拦下，表、数据和线上的代码都和之前一样；做得成，先把系统自己的数据另存一份（数据文件夹的 `backups/` 里），再改表，再换代码。发布审核页把每个迁移会做什么用大白话写出来（“表 orders 加了列 sku”“删掉表 notes，里面的 2 行数据一起没了”），会丢数据的那一个标红；`publish` 的结果里也有同样的话。已经做过的迁移不要再改：改了不会重做，发布会说出来，新的改动另写一个迁移。撤回一次发布换回的只是文件，它建的表、加的列和里面的数据都留着。迁移里不能自己写 `BEGIN`、`COMMIT`，也不能连别的数据库。
- **`_server/_fn/<名字>.js`**：和别的服务器函数一样（见下面），多了 `sql("SELECT …", [参数])`（返回所有行）、`sql.one(…)`（第一行或 `null`）、`sql.run("INSERT …", [参数])`，只能碰自己这个系统的 `app.db`。一次一条语句，只能读行、改行：不能挂别的文件，不能用 pragma，改表结构要写迁移，不在函数里改。一次最多返回 1,000 行。
- **`_server/interface.md`**：前端能请求什么，一个地址一个地址写清楚：方法、要带什么、回答什么、谁能用。系统被拿出去时它跟着走，别人照着它配后端，所以一次发布新加的地址必须写在里面，否则发布被拦下，并列出缺的是哪几个。
- **`_server/forms.json`**：后台怎么显示每张表：`[{"table": "products", "title": "产品", "title_column": "name", "order": "id desc", "fields": [{"column": "name", "label": "名称", "kind": "text"}]}]`。字段的 kind 是 `text`、`long_text`、`number`、`money`、`date`、`datetime`、`yes_no`、`picture`、`file`、`choice`（带 `options`）或 `link`（带 `to`：同一个系统的另一张表）。字段还可以写 `"readonly": true`（后台只显示、不让手改，给系统自己算出来的列）和 `"required": true`（手动保存时必须填）；表可以写 `"list": ["name", "price"]`，定列表里显示哪几列、按什么顺序。只认这些项，写了别的会被拒绝，不会悄悄不生效。没写进去的列后台不显示，没写进去的表后台没有。

**先试一试。** 草稿里的后端在预览里就能用：预览里的页面请求它的路由，是在一份用完就扔的数据副本上试运行，草稿碰不到线上数据。`run_function` 试一个函数；`app_data` 列出有哪些表、每张表的列和行数，还能跑一条只读的查询；`check_system` 在发布前把整个后端查一遍（每个路由都有函数、都写进了 `interface.md`，迁移能按顺序在空数据库上做成，`forms.json` 里的表都是迁移建的）。

**改行。** `forms.json` 里的每张表，在「数据」下面有一页。手动改一行立刻生效；谁、什么时候、改前改后都记下来，在这一行的页面上点一下就能撤回（之后又改过的不动）。`app_rows` 给 AI 和 agent 做同样的事：列出、查看、新增、修改、删除、历史、撤回。一次改很多行用 `change_many`（`values` 给选中的行同样的值，`compute` 按每一行自己的列算：`{"price": "round(price * 0.9, 2)"}`）和 `delete_many`，按 `filter`、`search` 选行，一次最多 1000 行，要么都成要么都不做；每一行的改动照样留着，`undo` 带 `change_ids` 一次撤回。

**把前端接进来。** `wrap_project` 把一个项目的 zip 放进一个端：它自己找出要对外提供的那一层（`dist`、`build`、`out`），把项目自己的文件里从 `/` 开始写的地址挪到这个端的网址下，把写在页面里的脚本移成文件；脚本请求后端的地址原样不动。然后 `read_front_end` 列出页面发出的每一个请求（`fetch`、`axios`、`XMLHttpRequest`、`EventSource`、表单），每个带上请求方式、在哪些文件里、附近的代码，AI 照着写出回答它们的路由。`check_end` 说出一个端还差什么才能照原样工作。

**跑起来再对一遍。** 读代码找地址总有读不到的：打包压缩过的、地址运行时才拼出来的。所以还有一层是真的看它跑：在后台预览里打开这个前端、点一遍、把能做的操作做一遍，页面实际发出的每个请求（`fetch`、`XMLHttpRequest`、`WebSocket`、`EventSource`、`sendBeacon`、表单，连同发往别的服务器的）都会记下来，同一个接口的多次调用合成一条（`/api/orders/:id`）。`read_front_end` 的 `seen` 列出它们和草稿现在接不接得住；`check_end` 把接不住的列进 `problems`，写着“预览里实际请求过”，有一个没接住就不算通过。没人在预览里打开过时（`seen` 是 0），`check_end` 会直说它的“通过”只是照代码读的。记录只在内存里，重启后重新点一遍；换了前端会自动清掉，也可以带 `forget_seen: true` 手动清。

**把系统拿出去。** `cms-harness take-out <系统> [目录]` 写出它已发布的页面（访客看到的样子）、其他网站文件和上传的文件、`data/app.db`（系统自己的表和行，不带 harness 记迁移的那张表）、`data/collections/`（每个集合的定义和线上的记录）、`data/people.json`（系统的账号、标签和 Argon2id 密码哈希）、`INTERFACE.md`（页面实际请求的地址，合上 `routes.json` 和 `_server/interface.md`；请求 `/api/v1/…`、`/account/…`、`/_fn/…`、`/_hc/…` 的都标成要替换的 harness 服务，写明它原来做什么），再加一份 `README.md`。账本、后台账号、登录会话、密钥、函数代码一样不带。
</details>

<details>
<summary><b>手动调整页面</b></summary>

在草稿预览里选中一个元素：点一下不会触发任何动作的地方、长按，或者右键。元素上方的工具栏可以改字号、粗细、斜体、下划线、颜色、对齐、样式预设、圆角、阴影、内边距，对所有宽度生效或只对当前宽度生效；还能复制、删除、上移或下移一层、在当前宽度隐藏。

- **写字。** 选中的文字再点一下，就在原地打字；在一段里按回车开始下一段。字存回它所在的文件（来自记录的字，就改那条记录的字段）。

- **移动和缩放。** 拖动元素来移动，拉手柄来缩放，都会吸附到旁边的元素，按住 Alt 关掉吸附。方向键每次移 1 px，Shift+方向键移 10 px。Cmd/Ctrl+Z 撤销，Shift+Cmd/Ctrl+Z 重做。Delete 删除元素，Cmd/Ctrl+D 复制一份。
- **图片。** 把图片拖进预览或粘贴进去：上传到这个系统的文件里，落在放下的地方，再用把手移动、调大小。
- **新网页。** 预览地址栏里的 **+** 问你标题和网址，按这个端首页的外框（head、头部、导航、页脚、脚本）建一个中间空着的新页面；AI 用 `new_page` 做同样的事。
- **画笔**（预览右下角）在你下一次点击的位置加上文字、矩形、圆、线、按钮或一张上传的图片。选中的图片可以换成另一张。
- **共用的元素。** 元素所在的模板被别的页面共用时，会标出「共用 · N 页」，它的调整可以限定在当前页面。
- **宽度。** 调整存在你正在看的那个宽度上。电脑版预览不会窄于 1024 px，面板更窄时按比例缩小显示。
- **和 AI 一起。** `get_site_file` 会返回 `hand_edits`，重写文件时这些调整跟着走；会丢掉某处调整的重写会被拒绝，除非带上 `replace_hand_edits: true`。

**发布时**，手动调整写进它所在的页面文件（文件里的一段样式），发布出去的前端自己就带着它们，系统拿出去也还在。发布之前它们是草稿，工具栏的铅笔一条条列出来，能一处一处撤销。

属性和取值都来自固定的列表，输入的文字会转义、不可能变成模板代码，只有上传的文件能放进模板。
</details>

<details>
<summary><b>服务器端函数</b></summary>

`_fn` 文件夹下的站点文件（`.js` 或 `.ts`）是服务器端的函数，网址是去掉扩展名的路径：`_fn/order.js` 是 `/_fn/order`，`teacher/_fn/grade.js` 是 `/teacher/_fn/grade`。放在某个端的文件夹里就归那个端，只让会员进的端，它的函数也只让会员调。源码永远不会被当成文件发出去。

`_server/_fn/` 下的函数没有自己的地址：要经过系统的路由（`_server/routes.json`）才能调到，地址里的参数在 `req.params` 里；`_server/` 下的任何东西都不会被当成文件发出去。一个系统的每个函数都有 `sql(…)`，读写系统自己的表（见「系统自己的后端」）；下面的 `db.*` 读写它的集合。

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

- 数据：`db.query(集合, {filter, sort, limit, offset, search, owner})`、`db.get(集合, 编号)`、`db.create(集合, 数据)`（第三个参数 `{owner: 会员编号}` 让记录归那个会员，像他自己加的一样）、`db.update(集合, 编号, 数据)`（第四个参数 `{version}` 是读到的 `_version`：这期间记录被改过就失败，不会盖掉）、`db.delete(集合, 编号)`。给 `db.create` 一个数组就一次写多条（最多 500 条，只算一次数据读写，全部写入或一条都不写），返回编号的数组。写入照样算在这次运行的半秒里，不过 500 条在 SQLite 上只要几毫秒，一次运行写得下几千条。`db.query` 返回 `{items, total, more}`；传 `total: false` 就不数总数，返回 `{items, more}`，集合很大时快得多。读写的是线上的数据，写入立即生效，和别的写入一样要通过字段校验，历史里记在 `fn:<文件>` 名下。函数不受集合访问规则的限制：谁能做什么，由函数自己判断。
- 会员：`members.get(编号)` 返回这个会员的 `id`、`email`、`name` 和属性，`members.set(编号, {kind: "teacher"})` 设属性（值写 `null` 是去掉）；会员是谁（邮箱、名字、密码）函数改不了。 账号由你发、不让访客自己注册的系统（公司的员工后台）还可以：`members.create({email, password, name, 其余的键是属性})` 建一个账号（密码至少 6 位，不受访客注册每小时 10 个的限制，不会替他登录），`members.setPassword(编号, 新密码)` 给忘了密码的人换一个（他原来登录着的地方都退出），`members.setStatus(编号, "disabled" 或 "active")` 停用、恢复一个账号（停用的人登录不了，`members.get` 也找不到他）。谁能让函数这么做，照样要在函数里自己判断。
- 汇总：`db.aggregate(集合, {filter, group_by, sum, avg, min, max})`。分组时一次列 100 组（`group_limit` 最多 1000），`group_total` 是一共有多少组，没列完用 `group_offset` 接着取。
- 通知：`notify("库存不足：" + item)` 发到 **设置 → 通知** 里接好的群，一次运行最多 5 条；运行不算数（出错、试运行）就不发。
- 回答：返回值就是 JSON；要别的状态码用 `reply(状态码, 内容)`。
- 共用的代码：`_fn` 下名字以 `_` 开头的文件，或者放在 `_fn` 里以 `_` 开头的文件夹里的文件（`_fn/_lib.js`、`shop/_fn/_shared/money.js`）是模块，没有网址，只给函数文件 import：`import { yuan } from "./_lib.js"`。只能用相对路径、写出扩展名，只能引入 `_fn` 文件夹里的 `.js`、`.mjs`、`.ts` 文件（哪个端的都行）。一个函数最多引入 30 个文件、共 1 MB。引入的文件不存在时函数写不进去；它没发布，函数也发布不了。
- 外部服务：`services.call(名字, 路径, {method, query, headers, json | form | body})` 向在 **设置 → 外部服务** 登记的服务发一个请求，返回 `{status, ok, headers, text, body}`（`body` 是读成 JSON 的回答）。路径只能接在登记的地址后面；密钥按登记的方式加上（`Authorization: Bearer`、一个请求头、网址参数或 Basic），回答里出现的会被抹掉；不跟随跳转；最多 10 秒（或 `timeout`，最多 60）、1 MB，一次运行最多 5 次；登记成 `https://*.example.com` 的服务是这个域名下的所有主机，调用时用 `host` 说是哪一台，每次都记在 `function_log` 里。等回答的时间不算在半秒里，等的时候用的是只读连接，不耽误别人写入：所以一次运行先调外部服务、再写数据，写过以后就不能再调。`services.hmac(名字, 文字, {hash, encoding, prefix, suffix, chain})` 用服务的密钥签（阿里云的 `密钥&`，AWS SigV4、腾讯云 TC3 的派生密钥用 `prefix` 和 `chain`），`services.sign(名字, 文字)` 用它的私钥做 RSA 签名（SHA256withRSA，base64；`{padding: "pss"}`），`services.verify(名字, 原文, 签名)` 用平台的公钥（公钥或证书）验对方的签名。试运行不会真的发请求，也不真的签名：`services.call` 返回 `{status: 0, trial: true}`，`hmac`、`sign` 给一个假的签名，所以草稿碰不到外面的任何东西；真的接通要发布以后试。同时在等外部服务的运行最多占一半的只读连接，再多的会马上得到「太忙」。
- `crypto`：`crypto.randomUUID()`、`crypto.random(n)`（n 个随机字节的十六进制，1 到 64）、`crypto.sha256(文字)`、`crypto.hmac(密钥, 文字)`（HMAC-SHA256 的十六进制）、`crypto.equal(a, b)`（用固定的时间比较两个字符串）。验证码和令牌必须用 `crypto.random`，不要用 `Math.random`。
- 请求的原样：`req.headers`（名字小写；`cookie`、`authorization` 和代理加上的头不给）、`req.raw`（请求内容的原文，一个字节都没动；`req.body` 是解析后的值）、`req.ip`。这样就能验 webhook 的签名：`crypto.equal(req.headers["x-signature"] || "", "sha256=" + crypto.hmac(SECRET, req.raw))`。
- 定时任务：`set_timer` 让环境自己调用一个函数，每隔 `every_minutes` 分钟一次，或者每天在 `at`（`"03:00"`，配合 `tz_offset_minutes`）跑。函数收到的 `req.method` 是 `"TIMER"`，`req.timer` 是 `{name, due}`，没有会员，也不过端的门；path 写成模块那样的文件（`/_fn/_jobs/sweep`），外面就调不到它。做不完的事分批做：返回 `{ again: true }` 会马上再被调用，一轮最多 20 次。服务器停过以后，到点没跑的只补跑一次。定时任务也是草稿，发布后才开始跑；左边栏最下面的 **定时任务** 列出它们和上一次运行的情况。
- 一次运行是一个事务：抛出异常、被中止，或者回答 400 及以上，它写的都不保留。
- 限制：最多运行 500 毫秒（数据读写执行的 SQL 也算在内，开始前排队等写入、等外部服务回答不算）、32 MB 内存、200 次数据读写，请求内容最大 64 KB。没有文件和进程，网络只有 `services`，也没有 `setTimeout`。
- 出错时访客只看到“这个功能出错了”，原因在 `function_log` 里。
- `run_function` 试运行草稿里的函数，什么都不会真的写入；要验签名时带上 `headers` 和 `raw`，`timer: true` 让它像定时任务那样被调用。后台预览里页面调用函数（GET）也是试运行。
- 导出成静态网站时，函数不会被导出，也不能工作。
</details>

<details>
<summary><b>人员、会员和访问规则</b></summary>

`set_member_login` 打开一个系统的会员账号后，它的端就有 `/account/signup`、`/account/login`、`/account/logout` 页面和 `/api/v1/members/*` 接口。会员不能登录后台。账号都由你发的，用 `set_member_signup` 把访客自己注册关掉：`/account/signup` 和注册接口就没有了，登录照常。

**一个系统一份人员名单。** 新建的系统，它所有的端共用一份人员名单。`set_people` 在系统上设一次：这里的人能带哪些标签（也就是岗位：`["销售", "仓库", "会计"]`）、人员页叫什么（`title`：员工、学员）、标签在那里叫什么（`tags_title`：岗位）。人员页在左边栏最下面、横线上面：管理员在那里建账号（一个邮箱，或者没有邮箱的人用一个普通的账号名；密码至少 6 位）、点选标签、换密码、停用。端只管自己的门（`set_end` 的 `enter`：`members`，或者一句看 `member.tag` 的条件）、访客能不能在这里注册、它的样子和它自己的助理。一个人的标签存在属性 `tag` 里，用 `、` 隔开；系统的函数读 `req.member.tag`，自己决定每个标签能做什么，内核不给它们任何含义。人员页背后的工具是 `create_member`、`set_member_password`、`set_member_tags`。

**系统 `site`，以及从它挪出去的端，还是每个端一份名单。** 在那里，账号在哪个端建、在哪个端注册，就是哪个端的，账号名也只要在这个端里不重复（网站和门店端可以各有一个 `admin`）；`move_member` 或人员页上的「移到…」可以把账号挪到别的端。账号在自己端的页面上登录，到了别的端就是没登录的访客，页面、函数、内容请求都一样。确实是同一批人用两个端时（网站的会员专区、学生和家长），`set_end` 的 `accounts` 让一个端用另一个端的账号；`signup: true` 让访客能在一个端自己注册。集合还是系统里所有的端共用，规则里写 `member.end == 'shop'` 就只让这个端的账号用。这样的端各自在「配置」里有人员页，能带的标签写在 `set_end` 的 `tags` 里。

**端里的 AI 助理。** 一个端可以给它自己的每个会员配一个助理：会员在这个端里对它说话，它只能替这个会员调用这个端自己已发布的函数，用的是这个会员的身份，走的是页面调函数的同一道门，所以函数拒绝这个人，也就拒绝他的助理。读取直接做，是试运行，函数写了什么都不留下；改动先由环境试运行一遍（什么都不留），再停下来等这个会员本人同意，只有带着他自己登录状态的请求（或者他自己配对的微信账号的回复）才会真的执行，一次。模型说“同意”不算，文件里写着同意也不算。它和后台的助手是两回事：设置、对话、能用的工具都各是各的。

- 开关：后台左边这个端的「配置 → AI 助理」，管理员填模型的接口地址、密钥和型号，保存时会用这三项试一次；三项清空就是关掉。密钥只在这一页填，存的时候加密，之后不再显示。
- 函数不用为它写什么：这个端已发布的每个函数，助理都能用（有地址的，模块和草稿不算）；它对一个函数知道些什么，默认由这个端自己的模型读函数的源码写一份说明，每个版本写一次、存下来，文件改了再写，第一次用到时才写，发布时不等它。模型连不上时，先拿文件开头的注释和前几行顶着。想说得更准，就在函数文件里写 `export const assistant = { read: "GET 回答什么", change: "POST 的 body 怎么写，每种做法要哪些字段" }`，有它就用它，不给助理用的那一种写 `null`；不让助理用这个函数，写 `export const assistant = false`（比如给别的服务回调的地址）。整个端可以在 `<端>/_fn/_assistant.js` 里写 `export const about = "这个端是做什么的、里面的说法、要小心什么"`。说明写错了只会让助理笨，不会让它多出权限。助理调用时 `req.assistant` 是 `true`；它改动写进去的记录，历史里会注明是哪个会员的助理代办的。读取（GET）是试运行：函数写了什么都不留下。试运行时 `services.call` 不会真的发出去，回答 `{status: 0, trial: true}`。
- 页面自己画对话框，环境不替它画：`GET /api/v1/assistant` 回答 `{ on, id, busy, messages, steps, streaming, error, pending }`（404 是这个端没开，401 是没登录）；`messages` 是说过的话，助理的每一句除了 `text` 还有 `html`（照后台对话的规矩把 Markdown 变成安全的几种标签，页面自己定样式，不用自己解析 Markdown），`steps` 是它调过的函数；`POST /api/v1/assistant/say` 发一句话（表单的 `text` 和文件，或 JSON `{"text": "…"}`）；`new EventSource("/api/v1/assistant/events")` 每有变化就送来一份同样的状态；`pending` 不是 `null` 时，把它的 `summary` 和这次调用本身（`function`、`body` 的每个字段，`would` 是试运行的回答）都给本人看，再 `POST /api/v1/assistant/approve/<id>` 或 `/decline/<id>`；`POST …/stop` 停下，`POST …/new` 重新开始。会员接自己的聊天软件（比如微信）是这个端自己的事，写在它自己的函数里，用的是任何函数都有的东西：`waits.set(key, {service, path, host, method, query, headers, json, timeout, then, data})` 让服务器在函数运行之外一直向外部服务发这个请求（每次最多等 60 秒，直到 `waits.stop(key)`），每次的回答交给函数 `then`（`req.method` 是 `"WAIT"`，`req.wait` 是 `{key, data, status, ok, body, text, error}`），它用同一个 key 再 `waits.set` 往下走；`ai.say(member, {conversation, text, files, then, data})` 把话交给这个会员在这个函数所在端的助理，在他自己的权限里做，这一轮结束时运行 `then`（`req.method` 是 `"ASSISTANT"`，`req.turn` 是 `{member, conversation, data, said, pending, error}`）；`ai.decide(member, {conversation, yes, then})` 同意或不同意等他的那一步，`ai.stop`、`ai.reset` 停下或重新开始；文件写成一个外部服务请求交过去（`{name, service, path, host, query, decrypt: {alg: "aes-128-ecb", key}}`），服务器在这一轮开始前去取，不经过函数；`secrets.get(name)` / `secrets.set(name, value)` 把令牌加密存着；`members.stamp(id)` 在会员换了密码时会变（停用后是 null）；`qr.svg(text)` 画二维码。这些都写在这次运行自己的事务里：运行失败就什么都没设上。替会员同意的函数是可信的代码，跟所有函数一样：只让这个会员自己的账号来决定。
- `check_end` 的结果里有 `assistant`：这个端有几个函数、助理能用几个、几个不让它用、有没有 `about`、页面有没有接 `/api/v1/assistant`、哪些声明读不了。
- 限度：一轮最多 20 次模型调用、30 次函数调用，每个会员每小时 60 轮，一次只等一件改动，等一个小时；附件和后台对话一样（每条 10 个、共 30 MB）。对话只在内存里，重启就没了（等同意的改动什么都还没做，不会留下半截）。

后台左边每个端的下面有一个**「配置」文件夹**，排在这个端的内容之后，用一条虚线和一个齿轮和内容分开：里面是这个端怎么运转要定的东西，不是它的业务内容。每个端一份名单的系统里，这个端的人员页就在这里（名字按这个端的说法起：`people_title`、`tags_title`）；每个系统里，这里还有每一个标了 `config: true` 的集合：带 `single: true` 的是一张设置表（门店名称、一个开关、一个门槛），打开就是表单本身；成列表的（仓库、品类、配送范围）是一张干净的表格。这些页是后台按集合的标题和字段画出来的，没有内容页的标签页、搜索和 CSV，是/否 画成开关，几选一画成一排可点的选项。对话在搭端的时候自己判断：以后会要人来改的东西放进配置、由页面和函数去读，不写死在文件里。没有东西要配置的端没有这个文件夹。

每个集合可以设定：
- 谁能看（`read`）：`public` 所有人、`members` 登录会员、`owner` 每个会员只看自己的、`private` 只有后台和接口密钥（默认），或一句条件，比如 `record.open == true or record.owner == member.id`。条件同时是列表的过滤器：每个人的列表、总数里只有自己能看的那些。搜索不按条件过滤：用条件来读的集合，访客和会员一律搜不到（只有接口密钥搜得到），它的记录也没有自己的页面。
- 谁能从网站提交（`create`）：`none`（默认）、`members`、`public`，或一句条件，比如 `member.kind == 'student' and data.class == member.class`。提交的内容直接上线并记下提交人，后台显示“N 条新”。网站表单提交到 `POST /<集合>/new`，接口用 `POST /api/v1/content/<集合>`。
- 规则还能往别处看（读、增、改、删的规则和端的进门条件都能用）：`exists(memberships, it.member == member.id and it.org == record.org)` 是“另一个集合里有一条线上记录满足条件”，成员关系这类事就这样写；`record.article.dept` 沿单值的关联字段取对方的字段；`now`、`today` 是现在的时间和日期（UTC），和日期字段比；`record.status in ['open', 'pending']`。一条规则最多往别处看 4 次；按时间读的页面不进缓存。
- 谁能从网站修改（`update`）和删除（`delete`）已有的记录：`none`（默认）、`owner`（提交它的会员）、`members`，或一句条件，比如 `record.owner == member.id and data.status == record.status`。条件里能用 `record.字段`、`record.id`、`record.owner`、`member`（已登录）、`member.id`、`member.email`、`member.name`、`data.字段`（改完之后的样子），以及 `== != < <= > >=`、`and or not` 和括号。修改和删除直接生效，历史里留着原来的内容。还有别的线上记录关联着它、或线上页面链接着它的记录删不掉；删掉的记录，后台为它存着的草稿一起作废。接口用 `PATCH` 和 `DELETE /api/v1/content/<集合>/<编号>`。读出来的每条记录都带 `_version`（版本号，线上内容每改一次加一）和 `_updated_at`（最后修改的时间）。改的时候在内容里带上读到的 `_version`（或者用 `If-Match` 头），这期间别人改过的话，就回答 409，不会悄悄盖掉别人改的；不带的话，后写的算数。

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
| `list_systems` | read | 列出环境里的系统：名字、标题、建立时间 |
| `create_system` `move_end` `delete_system` | structure，只有最高管理员 | 新建一个空的系统；把一个端连同它的人和只有它用的内容挪到另一个系统；删除一个系统和它的全部数据（先备份） |
| `read_front_end` | read | 一个系统（或一个端）草稿里的前端向后端发出的每个请求：地址、方法、文件、附近的代码；它拼地址用的前缀、它写着的别的服务器、它开的 socket |
| `check_system` | read | 把一个系统草稿里的后端整个查一遍：路由、函数、`interface.md`、迁移、`forms.json` |
| `app_data` / `app_rows` | read / write | 系统自己的表（列、行数、做过的迁移）和只读查询；列出、新增、修改、删除行，一次改或删很多行，看历史、撤回 |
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
| `write_site_file` `edit_site_file` `delete_site_file` `upload_site_bundle` | structure | 写网站文件（`_server/` 下的后端也是）、只改文件里的一处、上传打包好的网站 |
| `new_page` / `layout_record` | structure | 建一个和这个端一个样子的新网页；给一条记录的页面单独排版 |
| `wrap_project` / `check_end` | structure / read | 把现成的项目整个包进一个端，它请求后端的地址原样不动；检查一个端还差什么才能照原样工作 |
| `get_site_settings` / `set_site_settings` | read / structure | 站点名称、语言、模板文字翻译、import map、脚本来源 |
| `translation_status` / `set_translation` | read / write | 缺翻译和过期的内容；写翻译 |
| `set_member_login` | structure | 打开或关闭会员账号 |
| `set_member_signup` | structure | 打开或关闭访客自己注册（登录不变） |
| `set_people` | structure | 一个系统的那份人员名单：能带哪些标签，人员页和标签叫什么 |
| `create_member` `set_member_password` `set_member_tags` | write | 手工建会员账号、换密码、设一个人的标签 |
| `list_ends` / `set_end` `delete_end` | read / structure | 列出一个系统的端；新建、修改（标题、谁能进）、删除一个端（连同它的文件） |
| `list_members` / `set_member_status` `set_member_data` `move_member` `delete_member` | read / write | 列出会员；停用或恢复、设置属性、挪到别的端、彻底删除（要写对账号名） |
| `upload_media` | write | 上传图片或 PDF，返回路径和存下来的宽高 |

| `rehearse_upgrade` | structure | 在一份环境副本上把服务器上已有的新版本先试一遍，再换过去（在管理整个环境的管理员的对话里） |

跟系统有关的工具都带 `system`。所有密钥都能读。改结构、界面、网站文件和站点说明需要 `structure`。
</details>

<details>
<summary><b>环境变量</b></summary>

| 变量 | 默认值 | 作用 |
| --- | --- | --- |
| `HC_HOST` | `127.0.0.1` | 监听地址（Docker 镜像里是 `0.0.0.0`） |
| `HC_PORT` | `4200` | 端口 |
| `HC_DATA` | `data` | 数据目录，上传的文件也在这里（Docker 镜像里是 `/data`） |
| `HC_DB` | `<HC_DATA>/harness.db` | 分系统以前的数据目录放唯一数据库的地方；第一次启动时转成 `ledger.db` 和 `systems/site/data.db` |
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
| `HC_SECRET_KEY` | 不设 | 32 个字节的 base64：设置里保存的密钥都用它加密（外部服务的密钥、对话模型的密钥、联网搜索的密钥、通知的地址）。不设时服务器自己在数据目录里生成 `secret.key`。搬到新服务器要带上它，不然密钥要重新填 |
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
