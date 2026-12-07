# 页面模板（`templates/`）

`templates/` 里是这个系统线上（已发布）的页面模板源文件，原样拿出来，路径和它们在站点里的路径一样（`templates/news/_item.html` 就是站点的 `news/_item.html`）。这里只有 `.html` 文件，不含 `_server/` 下的、设置 `held_back` 里列着的、原样放进来的前端的（见第 7 节）。模板 include 的别的文件（例如 `.svg`）在 `site/` 里同样的路径上，从那里取（`held_back` 里列着的在 `held-back/` 里）。

`site/` 里的页面，是拿出来那一刻用这些模板画好的样子：没有人登录（`member` 是空的），每个端的门都开着，地址不带查询参数。内容以后会变、要分页、要搜索、要给登录的会员看不同的东西，就得继续"现画"：用一个兼容 Jinja2 的模板引擎读 `templates/`，照这份说明提供同样的变量、函数和过滤器。

原来画页面的是 minijinja 2（Jinja2 语法的 Rust 实现）。下面说的都是它在这个程序里的设置和行为。

## 1. 引擎的设置

- **语法**：标准的 Jinja2 写法，`{{ … }}`、`{% … %}`、`{# … #}`，没有改定界符，没有打开 `trim_blocks`、`lstrip_blocks`。每个模板写进来时都用这个引擎检查过语法。每次发布时，上线后能单独打开的每个页面都先用它画一遍（被别的模板引用的布局、片段不单独画，只有会员能进的端里的不画，记录页模板用每个公开集合的第一条记录画），画不出来就不发布。
- **自动转义**：所有模板都按 HTML 转义，不看文件扩展名，被 include 进来的 `.svg`、`.txt` 也一样。转义 `&`、`<`、`>`、`"`、`'`、`/` 六个字符，写成 `&amp;`、`&lt;`、`&gt;`、`&quot;`、`&#x27;`、`&#x2f;`。别的引擎转义的字符和实体的写法可能不一样：浏览器读出来意思一样，字节不一样。富文本字段的值和 `img()` 的结果是"安全的"，原样输出，不再转义；`|safe` 照常可用。
- **没有的值**：链式未定义（chainable undefined）。不存在的变量、不存在的属性、"没有的东西的属性"都不报错，打印出来是空，`{% if %}` 里是假，`{% for %}` 一次也不循环。
- **空值**：值是 none（JSON 的 `null`，比如没填的字段）时打印为空字符串，不是 `None`。真假值打印成 `True`、`False`；列表、对象直接打印出来的样子，换一个引擎不一定一样。
- **找模板**：`{% extends %}`、`{% include %}`、`{% import %}`、`{% from … import %}` 里写的名字，是从站点根目录算起的路径，也就是 `templates/` 里的相对路径；不相对于写它的那个文件。名字要合站点文件路径的规矩：只能用英文字母、数字和 `. _ / -`，不以 `/` 开头或结尾，不含 `..`、空的段和只有 `.` 的段，最长 {{site::MAX_PATH}} 个字符，扩展名是站点文件能用的，不以 `admin/`、`api/`、`uploads/` 开头；不合规矩的名字、二进制文件、不存在的文件都算找不到，页面出错。以 `_hc/` 开头的只找得到五个名字，是本程序自己带的模板，不是站点的文件，也不在拿出来的东西里：`_hc/layout.html`、`_hc/home.html`、`_hc/404.html`、`_hc/account.html`、`_hc/record.html`。
- **能用的内置过滤器和测试**：minijinja 默认的那一套，加上 `urlencode`。没有 `tojson`，也不支持 `{% break %}`、`{% continue %}`，所以模板里不会有它们。其中这几个 Jinja2（对照的是 3.1.6）没有，模板里用到了要自己补：过滤器 `split`、`lines`、`chain`、`zip`、`bool`，测试 `startingwith`、`endingwith`、`int`、`safe`，全局函数 `debug`。
- **上限**：画一个页面最多执行 {{site::FUEL}} 步（minijinja 的 fuel：模板执行的内部指令，大多数每条算一步），超过了页面出错，多半是死循环。画一个页面最多读 {{site::MAX_ASKS}} 次内容或文件：加载一个模板文件（`_hc/` 的不算）、调用一次 `collection`、`count`、`search`、`record`，`img()` 读一张 `/uploads/` 图片的尺寸，记录页读一次 `item`，各算一次；超过了页面出错。
- **出错**：页面画不出来时，线上回答 500 和一页"页面出错了"。

## 2. 每个页面都有的变量

没有 `page`、`record`、分页之类的变量。分页由模板自己做：读 `request.query`，用 `collection(…, offset=…)` 和 `count()`（见第 4 节的例子）。

| 变量 | 样子 | 说明 |
|---|---|---|
| `site` | `{name, origin}` | `name`：网站的名字（`system.json` 的 `site_name`，没有就是服务器配置的名字）。`origin`：网站对外的地址，形如 `https://example.com`。 |
| `request` | `{path, query}` | `path`：浏览器发来的地址路径，原样（非 ASCII 字符是百分号编码的），多语言网站上带着语言前缀。`query`：查询参数，名字 → 值（都是字符串，已解码；同一个名字出现几次，取最后一个）。 |
| `member` | 对象或 none | 没登录的访客是 none；会员登录没打开、或账号不是这个地址所在的端用的，也是 none。登录的会员是：`id`、`email`（登录用的账号，`data/people.json` 里的 `account`）、`name`、`end`（账号属于哪个端）、`tags`（标签的列表；有标签的还有 `tag`，标签原来的那串文字），再加上这个人的每一个属性（`data/people.json` 里的 `attributes`）。 |
| `lang` | 字符串 | 只有一种语言的网站：访客选的 `zh` 或 `en`（地址里的 `?lang=`，否则 cookie `hc_lang`，否则浏览器的第一个语言：`zh` 开头或没写是 `zh`，别的是 `en`）。多语言网站：这个地址的语言代码，比如 `en`、`zh-tw`。 |
| `html_lang` | 字符串 | 给 `<html lang>` 用：单语言网站是 `zh-CN` 或 `en`，多语言网站就是语言代码。 |
| `dir` | `ltr` 或 `rtl` | 单语言网站总是 `ltr`。多语言网站上，语言代码 `-` 前面那一段是 `ar`、`he`、`fa`、`ur`、`yi`、`ps`、`sd`、`ug`、`dv` 的是 `rtl`，别的是 `ltr`。 |

`site/` 里的页面画的时候：`member` 是 none，`request.query` 是空的；单语言网站上 `lang` 是 `zh`、`html_lang` 是 `zh-CN`。

**只有多语言网站才有的**（`system.json` 里有 `languages` 时）：

| 变量 | 样子 | 说明 |
|---|---|---|
| `languages` | 列表 | 这个页面在每种语言里的版本，每项 `{code, name, url, current, dir}`：`url` 是完整地址（有自己域名的语言用 `<origin 的协议>://<域名>/…`，否则 `<origin>/<代码>/…`，默认语言不带代码），`current` 是不是现在这种。记录页上，记录在哪种语言里不显示（或拼不出它的地址），那种语言就不在列表里。 |
| `suggested_lang` | `languages` 里的一项，或 none | 看访客浏览器想要的前三种语言，找到的第一种这个网站有的（语言标签等于它的代码，或以 `代码-` 开头）；它就是现在这种语言、或这一页没有那种语言的版本时是 none。`site/` 里总是 none。 |
| `_site_lang` | `{code, chain, default, prefix}` | 现在的语言；`chain` 是找译文的顺序（自己、它的回退语言、默认语言）；`prefix` 是地址前缀（`/en`，默认语言和用自己域名时是空的）。 |
| `_strings` | 对象 | `system.json` 的 `strings` 里这种语言的那一份：原文 → 译文。给 `t` 过滤器用。 |

**记录页多出来的**（见第 6 节）：

- `route`：`{collection, id}`，这一页是哪个集合的哪条记录。
- `item`：这条记录，样子见第 3 节；读不到时是 none。

**登录、注册页**（地址 `/account/login`、`/account/signup`）：

- 站点有 `account/login.html`（`account/signup.html`）这个文件时，浏览器打开这个地址，它就像普通页面一样画，只有上面那些变量；要知道登录后去哪，自己读 `request.query.next`。
- 没有这个文件时，画本程序自带的 `_hc/account.html`（会员登录没打开，或要注册而这里不让注册，回答 404）。
- 表单提交到 `/account/login`、`/account/signup`（退出是 `/account/logout`），这是 harness 的服务，见 `INTERFACE.md`。登录或注册失败时，harness 再画一次这个页面（有 `account/<login 或 signup>.html` 就画它，没有就画自带的），多给这些变量：`mode`（`"login"` 或 `"signup"`）、`next`（登录后去的地址，只会是本站以 `/` 开头的路径，否则是空的）、`email`、`name`（刚才填的）、`error`（出错的原因，中文）、`signup`（这里能不能注册，真或假）。
- `account/` 下的页面不在 `site/` 里。

**只有 `_hc/` 自带模板才有的**：`admin_url`（后台的地址）、`builtin`（真）。站点自己的模板拿不到。

## 3. 一条记录在模板里的样子

`collection()`、`search()` 列表里的每一项，`record()` 的结果，记录页的 `item`，都是一个对象：

- `id`：记录的编号（整数）。
- `url`：记录页的地址（字符串）。这个集合没有记录页的模板（`<集合名>/_item.html` 和 `_item.html` 都没有），或者地址规则里有一段填不出来，或者在这种语言里不显示，就是 none。多语言网站上带语言前缀。
- 集合定义里的每一个字段，用字段名取。记录里没有这个字段时，是定义里的 `default`，没有 `default` 就是 none。
  - `text`、`select`、`date`：字符串（日期是 `YYYY-MM-DD` 或 `YYYY-MM-DDTHH:MM:SSZ`）。
  - `richtext`：HTML，原样输出不转义。里面指向别的记录的链接存的是 `/_r/<id>`，画的时候换成那条记录现在的地址（`"/_r/<id>"` 这种写法，读者读得到那条记录、它有记录页时才换，否则留着 `/_r/<id>`）。拿出来的 `data/collections/` 里，这些链接已经按默认语言换成了地址（见那里的 `about`）。
  - `number`：数字。`boolean`：真或假。
  - `media`：文件的地址，`/uploads/<名字>` 或一个 `http(s)://` 地址。
  - `relation`：关联记录的 `id`（整数），不会自动展开；要它的内容用 `record(目标集合, id)`。
  - 字段是 `multiple` 的：上面这些值组成的列表。
- 没有别的：`_version`、`_updated_at`、`_slug`、`_owner` 这些在 `data/collections/` 里有，模板里没有。`search()` 的结果多两个：`_collection`、`_snippet`。
- 遍历这个对象时，键按名字的字节顺序排（`_collection`、`_snippet` 在最前）。
- 多语言网站上，`text`、`richtext` 字段（设了 `translate: false` 的除外）是这种语言的译文：按 `_site_lang.chain` 的顺序找第一个不空的译文，都没有就是默认语言的原文。

## 4. 函数

### `collection(name, filter, sort, limit)`，另有关键字参数 `offset`

列出集合 `name` 里的记录。

- 参数：`name` 集合名（字符串）。`filter`、`sort`、`limit` 可以按位置传，也可以用关键字传，两种都给时关键字的算数；`offset` 只能用关键字。别的关键字参数会让页面出错。
  - `filter`：筛选条件，写法见下面"筛选的写法"。不给或 none 就是不筛选。
  - `sort`：按哪个字段排序，前面加 `-` 是倒序，比如 `"-date"`。只能是 `id` 或者有索引的字段（字段定义里 `index` 或 `unique` 为真，或在集合的 `indexes` 里），否则页面出错。不给时按 `id` 倒序（新加的在前）。字段值一样的，按 `id` 同一个方向排；没有这个字段值的记录，正序排在最前，倒序排在最后。
  - `limit`：最多几条，默认 20，必须在 1 到 100 之间，否则页面出错。
  - `offset`：跳过前面几条，默认 0，不能小于 0，否则页面出错。
- 返回：记录的列表，每项的样子见第 3 节。只有已发布的记录。
- 谁能看：按集合的读权限（`definition.access.read`），以画这一页的人来算：
  - `public`：都给。
  - `members`：登录的会员才给；没登录的访客得到空列表。
  - `owner`：会员只得到自己在网站上加的记录（`_owner` 是他的 `id`）；没登录的访客得到空列表。
  - `private`（只有后台能读）、集合不存在、集合还没上线：页面出错。
  - 读权限是一条规则（`definition.access.read` 写的不是上面四个词，而是一个条件）：只给规则放行的记录。
- 多语言网站上非默认语言的页面，先查出最多 `limit` 条，再去掉这种语言里不显示的记录，所以可能少于 `limit` 条。

**筛选的写法**（`collection` 和 `count` 一样）：一个对象，键是字段名，值是要等于的值，或者一个"运算符 → 值"的对象，几个条件要同时满足：

```
{{ collection("news", filter={"category": "notice", "date": {"gte": "2026-01-01", "lt": "2027-01-01"}}) }}
```

- 字段只能是 `id` 或者有索引的字段（同 `sort`），否则页面出错。
- 运算符：`eq` 等于（直接写值就是它）、`ne` 不等于、`gt` 大于、`gte` 大于等于、`lt` 小于、`lte` 小于等于、`contains` 包含这段文字（只能用于 `text` 字段，`%` 和 `_` 就是普通字符，英文字母不分大小写）、`in` 等于列表里的任何一个（列表要有 1 到 100 个值）、`null`（写 `true` 找没有值的，写 `false` 找有值的；`text`、`richtext`、`date`、`select`、`media` 字段只有空格也算没有值）。别的运算符、空的运算符对象都会让页面出错。
- 值的类型要对：`id` 和 `relation` 字段是整数，`number` 是数字，`boolean` 是真或假，别的字段是字符串；`date` 要是真实存在的日期，`select` 要是选项之一。不对就页面出错。
- `multiple` 的字段只能用 `eq`（含有这个值）、`ne`（不含）、`in`（含有其中任何一个）、`null`（`true` 是一个也没有）。

### `count(name, filter=…)`

`collection(name, filter=…)` 不限条数时会列出几条，给分页用。

- 参数：`name` 按位置传；`filter` 只能用关键字传，写法同上。
- 返回：整数。
- 集合不存在、没上线、是 `private`，或者画这一页的人读不了它：返回 0，不出错。筛选写错了照样出错。
- 和 `collection` 一样按读权限、读规则来数。多语言网站上，这种语言里不显示的记录也数进去。

分页的例子：

```
{% set per = 10 %}
{% set n = (request.query.page or 1)|int %}
{% for p in collection("news", sort="-date", limit=per, offset=(n - 1) * per) %}
  <a href="{{ p.url }}">{{ p.title }}</a>
{% endfor %}
{% if n * per < count("news") %}<a href="?page={{ n + 1 }}">下一页</a>{% endif %}
```

### `record(name, id)`

集合 `name` 里编号是 `id` 的那一条。

- 参数：两个都按位置传；`id` 是整数，给 none 或字符串页面出错。
- 返回：一条记录（第 3 节的样子），或者 none：没有这条、它不在这个集合里、没发布、画这一页的人读不到它（`members`/`owner` 集合给没登录的访客、读规则不放行）、在这种语言里不显示。
- 集合不存在、没上线、是 `private`：页面出错。

### `search(q, collection=…, limit=…)`

全文搜索已发布的记录。

- 参数：`q` 要搜的文字，按位置传。`collection`（只搜这个集合）和 `limit`（最多几条，默认 20）只能用关键字传；`limit` 小于 1 当 1，大于 50 当 50，不出错。
- 返回：记录的列表，最相关的在前。每项是第 3 节的样子，再加 `_collection`（它是哪个集合的）和 `_snippet`（一段纯文字：从 `q` 里某个词（按空白分开）的头两个字最早出现的地方往前 30 个字起（都没出现就从头起），取 100 个字，连续的空白合成一个空格，前后被截掉的地方加 `…`）。
- 搜什么：记录各字段里的文字（富文本去掉标签，`/uploads/` 开头的地址不算）。中文、日文、韩文按相邻两个字一组来比，一串只有一个字时就是这个字；别的文字按词。不分大小写。每个词都要有；`q` 以字母或数字（不是中日韩文字）结尾时，最后一个词按前缀匹配。`q` 里没有词时返回空列表。
- 范围：定义里 `search` 为假的集合不参加。画这一页的人读不到的集合、读规则不放行的记录不出现。多语言网站上按这种语言的文字来搜，这种语言里不显示的记录不出现。匹配的记录超过 {{search::NEWEST}} 条时，只在编号最大（最新）的 {{search::NEWEST}} 条里排序；按相关度先取 500 条，再按权限筛。
- `collection` 写了不存在的集合：返回空列表，不出错。

### `img(src, alt=…, sizes=…, class=…, eager=…)`

把一张上传的图片写成一个完整的 `<img>` 标签。

```
{{ img(p.cover, alt=p.title, sizes="50vw", class="cover") }}
```

- 参数：`src` 图片地址，按位置传。下面这些只能用关键字传，别的关键字会让页面出错：
  - `alt`：默认空字符串，总会写出 `alt` 属性。
  - `sizes`：默认 `"100vw"`。
  - `class`：默认没有；空字符串也当没有。
  - `eager`：默认假。真：这是访客第一眼看到的图，写 `fetchpriority="high"`；假：写 `loading="lazy"`。两种都写 `decoding="async"`。
- `src` 去掉首尾空白后是空的（或者不是字符串）：返回空字符串，不写标签。
- `src` 是 `/uploads/<名字>`（名字是 32 位小写十六进制加扩展名，后面没有 `?`、`#`）、又是这个系统存着的图片时，读出图片的宽 W 和高 H：
  - 写 `width="W"`、`height="H"`。
  - 地址以 `.jpg`、`.png` 或 `.webp` 结尾（区分大小写）时，取 384、640、828、1200、1920 里比 W 小的那些宽度：`srcset` 是每个宽度的 `src?w=<宽> <宽>w`，最后加原图 `src Ww`，同时写 `sizes`。这些宽度里有 828 或更大的，`src` 写成 `src?w=828`；否则是原图地址。
  - 没有比 W 小的宽度（或者不是这三种扩展名）：不写 `srcset`、`sizes`，`src` 是原图。
- 别的地址（别的网站的图、`/uploads/~<系统名>/…` 这种别的系统的上传、读不出尺寸的文件）：只写 `src`、`alt`、`class` 和加载方式，没有宽高和 `srcset`。
- 属性的顺序：`src`、`srcset`、`sizes`、`width`、`height`、`alt`、`class`，然后是加载方式。属性值里的 `&`、`<`、`>`、`"` 转成实体。返回的是安全的 HTML，原样输出。

## 5. 过滤器

### `t`

`{{ "关于我们"|t }}`：页面上的文字换成这一页语言的说法。

1. 有 `_strings`（只有多语言网站有）、它里面有这段文字，就用它对应的译文。
2. 否则，`lang` 是 `en` 时，查本程序自己界面用的英文词表（它不在拿出来的东西里，网站自己的文字一般查不到）；查到就换，查不到原样。
3. 否则原样。不是字符串的值，输出它的文字形式。

结果照常转义。

### `thumb(w)`

`{{ p.image|thumb(640) }}`：把上传图片的地址换成一个不超过某个宽度的地址。

- `w`：想要的宽度，非负整数，必须给。实际用 384、640、828、1200、1920 里不小于 `w` 的最小那个，都比 `w` 小就用 1920。所以 `thumb(640)` 是 `?w=640`，`thumb(700)` 是 `?w=828`，`thumb(5000)` 是 `?w=1920`。
- 只处理以 `/uploads/` 开头、以 `.jpg`、`.jpeg`、`.png`、`.webp` 结尾（不分大小写）、本身没有 `?` 的地址：返回 `<地址>?w=<宽度>`。别的值原样返回；none 或不是字符串的值返回空字符串。

### `date`

`{{ p.date|date }}`：日期按这一页的语言来写。

- 值是 none（没填）输出空字符串；不是字符串的值先变成文字再按下面的规矩。
- 只看前 10 个字符 `YYYY-MM-DD`（后面的时间不管）；年、月、日读不出来，或月份不在 1 到 12，原样输出。
- 按 `lang` 中 `-` 前面那一段（`zh-tw` 算 `zh`）：

| 语言 | 写法（2026-03-05） |
|---|---|
| `zh`、`ja` | `2026年3月5日` |
| `ko` | `2026년 3월 5일` |
| `en` | `Mar 5, 2026` |
| `fr` | `5 mars 2026`（月份：janv. févr. mars avr. mai juin juil. août sept. oct. nov. déc.） |
| `es`、`pt` | `5 mar 2026`（月份：ene feb mar abr may jun jul ago sept oct nov dic） |
| `de`、`ru`、`pl`、`tr` | `05.03.2026` |
| 别的 | `2026-03-05` |

### `number(decimals)`

`{{ p.views|number }}`、`{{ p.rate|number(2) }}`：数字加千位分隔符。

- `decimals`：小数位数，默认 0，只能按位置传。按这个位数取整（Rust 的 `{:.N}` 格式化）。
- 值是 none 输出空字符串；不是数字（比如字符串）页面出错。负数前面加 `-`。
- 按 `lang` 中 `-` 前面那一段选分隔符：`fr`、`ru`、`pl`、`cs`、`sv`、`nb`、`fi` 千位用窄不换行空格（U+202F）、小数点用 `,`；`de`、`es`、`it`、`pt`、`nl`、`tr`、`id` 千位用 `.`、小数点用 `,`；别的千位用 `,`、小数点用 `.`。

### `money(currency)`

`{{ p.price|money }}`、`{{ p.price|money("USD") }}`：金额。

- `currency`：ISO 货币代码，默认 `"CNY"`，只能按位置传，不分大小写。
- 值是 none 输出空字符串；不是数字页面出错。
- 小数位：`JPY`、`KRW`、`VND`、`IDR` 是 0 位，别的 2 位。数字部分照 `number` 的规矩写。
- 符号：`CNY` 和 `JPY` 是 `¥`，`USD` `$`，`EUR` `€`，`GBP` `£`，`KRW` `₩`，`HKD` `HK$`，`TWD` `NT$`。
- 有符号时：语言是 `fr`、`de`、`es`、`it`、`pt`、`ru`、`pl`、`nl` 的写成 `数字 符号`（中间一个空格），别的写成 `符号数字`（`¥1,299.00`；负数是 `¥-1,299.00`）。没有符号的货币写成 `数字 代码`（`1,299.00 CHF`）。

## 6. 地址怎么找到模板

一个地址按下面的顺序找，先找到的算数。（`admin`、`api`、`uploads`、`_hc` 开头的地址和 `/mcp` 是 harness 自己的，不是页面。）

1. **语言**（多语言网站）：地址第一段是某种非默认语言的代码（`/en/about`），就是那种语言，并把这一段去掉再往下找（`/en` 就是英文的首页）；不是的话，请求的主机是某种语言的 `domain`，就是那种语言；都不是就是默认语言。没有语言版本的模板文件：每种语言用同一个模板，变的只是变量和内容。
2. **文件**：按地址试这些文件名：
   - `/` → `index.html`
   - 以 `/` 结尾的 `/a/b/` → `a/b/index.html`
   - 最后一段带 `.` 的 `/a/b.css` → `a/b.css`（`.html` 文件当页面画，别的文件直接发出，`.ts`、`.tsx`、`.jsx` 先转成 JavaScript）
   - 别的 `/a/b` → 先 `a/b.html`，再 `a/b/index.html`

   这些文件不算：`_item.html`（在哪个文件夹里都一样）、`_server/` 下的、函数的源代码（`_fn` 文件夹里的）、设置 `held_back` 里列着的文件。
3. **记录页**：
   - `/_r/<id>` 永久跳转（301）到那条记录现在的地址；画这一页的人读不到它、或它没有记录页时，回答 404。
   - 有记录页模板的集合（先找 `<集合名>/_item.html`，没有再用站点的 `_item.html`），按集合名的顺序，拿地址去比它的地址规则（`data/collections/<集合名>.json` 里 `definition.url`，没写就是 `/{集合名}/{slug}`）：段数要一样，写死的段要相同，`{slug}` 或 `{id}` 那一段用来找记录，别的 `{…}` 段什么都行。`{slug}` 按记录现在的 `_slug` 找，找不到再按它用过的 `_old_slugs` 找；非默认语言里，先找这种语言的译名 `_i18n.<代码>._slug`，再找默认语言的。画这一页的人要读得到这条记录（读权限同 `record()`）。
   - 找到了，但请求的地址不是这条记录的标准地址（旧的 slug、别的字段写得不一样、换了语言的 slug）：永久跳转到标准地址。
   - 是标准地址：用这个集合的记录页模板画，变量多 `route` 和 `item`。
   - 标准地址按规则一段段填：`{slug}` 是 `_slug`（非默认语言有译名就用译名），`{id}` 是编号，`{字段}` 是那个字段的值（文字转小写，各种文字的字母和数字留下，别的连续字符变成一个 `-`，去掉首尾的 `-`，最长 60 个字；数字、真假照写；没有值就填不出来），`{关系字段.slug}`、`{关系字段.id}` 是关联记录的 slug 或编号；非默认语言、又没有自己域名的，前面加 `/<代码>`。
4. `sitemap.xml`、`llms.txt`、`robots.txt`：站点没有这个文件时由 harness 生成。公开页面的地址超过 50,000 个时，`sitemap.xml` 是一个索引（`<sitemapindex>`），列出 `sitemap-1.xml`、`sitemap-2.xml`……，每个最多 50,000 个地址、50,000 行 `xhtml:link`，按页面的顺序接着排；不超过时就是一个文件。这些文件都在 `site/` 里。
5. **登录、注册**：`/account/login`、`/account/signup`，见第 2 节。
6. **首页**：`/` 没有 `index.html` 时，是 harness 自带的欢迎页，不是这个网站的页面。
7. **`200.html`**：地址最后一段不带 `.`、上面都没接住时，画这个地址所在端的 `<端>/200.html`；地址不在任何端里，就画站点根目录的 `200.html`。没有就往下。用普通变量画，回答 200。（自己在浏览器里分路由的前端用它。）
8. 地址最后一段带 `.`、又不是 `.html`/`.htm`，文件不存在：回答 404 和一行字，不画页面。
9. **404**：画 `404.html`（只看站点根目录），没有就画自带的 `_hc/404.html`，回答 404。

"端"是 `system.json` 的 `ends` 里的每一项，每个是站点里的一个顶层文件夹。

## 7. 不是页面的文件

- **记录页模板** `_item.html`、`<集合名>/_item.html`：只用来画记录页，自己的地址上不回答。
- **布局和片段**：被别的 `.html` 文件用 `extends`、`include`、`import`、`from` 引用到的文件（harness 是在文字里找这几个词后面（隔着空白）紧跟的带引号的名字）。它们作为引用它们的页面的一部分画，用的是那个页面的变量。harness 不把它们算成页面：不进 `sitemap.xml`，`site/` 里也没有单独画的它们；有人直接打开它的地址，能单独画出来就照画，画不出来就回答 404。
- **名字里有一段以 `_` 开头的**（比如 `_partials/nav.html`）、`404.html`、任何 `200.html`、`account/` 下的：不算公开页面，不进 `sitemap.xml`，`site/` 里不按自己的地址画。（在 harness 里，除了 `_item.html`，它们按自己的地址打开时照样会画。）
- **原样放进来的前端**：一个端（或整个站点）是把做好的前端原样放进来的（设置 `as_is` 里有它），它的 `.html` 不是模板，harness 原样发出，从不当模板画。
- **只有 `.html` 当页面画**。别的文本文件（`.svg`、`.txt` 等）不当模板，直接发出；只有被 `include` 进模板时才当模板画，那时同样按 HTML 转义。

## 8. 图片地址里的 `?w=`

`/uploads/<名字>?w=<宽度>` 是请本程序给出这张上传图片不超过这个宽度的一份：

- 宽度只认 384、640、828、1200、1920。别的宽度、读不懂的 `w`，给原图。
- 只缩 JPEG、PNG、WebP；GIF、PDF 给原图。图片本来就不比这个宽，给原图，从不放大。缩出来的 PNG 还是 PNG，JPEG 和 WebP 缩出来是 JPEG。
- 页面里的 `?w=` 地址来自 `thumb` 过滤器、`img()` 的 `src` 和 `srcset`，也可能是模板里手写的。
- 这是本程序自己的服务。`site/` 里的上传文件只有原图，没有缩小的那几份：放到一个不认 `?w=`、只按路径给文件的地方，页面照样能看，只是图片按原尺寸下载。要保住小图，就自己生成这几个宽度的文件并改写地址，或者换一个能按宽度缩图的图片服务。
- 系统不是 `site` 时，它的上传在 `/uploads/~<系统名>/` 下面。`thumb` 照样会加 `?w=`；`img()` 读不出这种地址的尺寸，只写一个普通的 `<img src>`。

## 9. 在别的引擎里重画

要用别的引擎画出和 harness 一样的页面，要准备这些：

1. **引擎设置**，照第 1 节。用 Jinja2 的话，大致是：

   ```python
   from jinja2 import Environment, FileSystemLoader, ChainableUndefined
   env = Environment(
       loader=FileSystemLoader(["templates", "site"]),  # 名字从根目录算，先找 templates/；被 include 的 .svg 等在 site/
       autoescape=True,                                 # 不看扩展名，全部 HTML 转义
       undefined=ChainableUndefined,                    # 没有的值一路都是空
       finalize=lambda v: "" if v is None else v,       # none 打印为空，不是 None
   )
   ```

   再补上第 1 节说的 Jinja2 没有的内置过滤器、测试和函数。minijinja 里 `import`、`from … import` 进来的模板看得到页面的变量，Jinja2 默认看不到，要写 `with context`。模板引用了 `_hc/` 开头的名字的，要自己准备这些文件。上限（{{site::FUEL}} 步、{{site::MAX_ASKS}} 次读取）可以不照搬，但要防死循环。
2. **五个函数** `collection`、`count`、`record`、`search`、`img` 和**五个过滤器** `t`、`thumb`、`date`、`number`、`money`，参数、返回值、出错和不出错的情况照第 4、5 节。`t`、`date`、`number`、`money` 要读这一页的 `lang`（和 `_strings`），在 Jinja2 里用 `pass_context`。`img()` 的结果和富文本字段的值要标成安全的（`markupsafe.Markup`）。数据从这里来：
   - 记录：`data/collections/<集合名>.json` 的 `records`，都是线上的。字段值在字段名下；`_slug`、`_old_slugs` 给地址用（`url` 怎么拼见第 6 节第 3 步）；`_i18n.<代码>` 是译文；`_owner` 给 `owner` 权限用。
   - 集合定义：同一个文件的 `definition`：`fields`（字段、类型、`multiple`、`default`、`index`、`unique`、`translate`）、`indexes`、`access.read`（四个词之一，或一条读规则）、`url`、`search`、`untranslated`。
   - 语言和译文：`system.json` 的 `languages`、`strings`；网站名：`site_name`。
   - 会员：`data/people.json`。
   - 搜索要自己实现，返回的样子保持第 4 节那样。
3. **变量**：每页都给第 2 节那些，记录页再给 `route`、`item`。
4. **地址到模板**：照第 6 节，包括 301 跳转、`200.html` 和 404。
5. **画完以后 harness 还会改页面**，这些不是模板画的，只在 `site/` 的页面里看得到；要一样，自己加：
   - 紧跟在 `<head>` 后面：`<script type="importmap">`，内容是 `system.json` 的 `import_map`（JSON 里的 `<` 写成 `\u003c`）。
   - 多语言网站、这一页有两种以上语言的版本时，紧跟在 `<head>` 后面：每种语言一个 `<link rel="alternate" hreflang="<代码>" href="<languages 里的 url>">`，再加一个 `hreflang="x-default"`，指向第一种（默认）语言。
   - 多语言网站上带前缀的语言（`/en`），页面里以 `/` 开头的 `<a href>`、`<area href>` 和不是 `method=post` 的 `<form action>` 前面加上前缀（`/about` 变成 `/en/about`，`/` 变成 `/en/`）。不改：带 `hreflang` 的链接、已经在某种语言下面的、最后一段带 `.` 的（文件）、harness 自己的地址（第一段是 `admin`、`api`、`uploads`、`_hc`、`mcp` 的，以及 `//` 开头的别的网站）和函数的地址（`_fn` 文件夹下的）。`<script>`、`<style>` 里面不动。
   - 在后台预览里手动调过、还没写进文件的样式，和一条记录自己的版面（记录里的 `_page`）：画成 `<style data-hc-canvas>` 放在 `</head>` 前面（`</head>` 后面还有 `<!-- /hc:edits -->` 的，放在最后一个它后面），被调过的元素加 `data-hc="…"` 属性。发布时已经写进文件的手动调整就在模板里：`<!-- hc:edits -->` 和 `<!-- /hc:edits -->` 之间的 `<style data-hc-edits>`，以及元素上的 `data-hc-style` 属性，有的按 `request.path` 只在某一页生效。它们就是普通的 HTML 和模板，留着就行。
   - `.ts`、`.tsx`、`.jsx` 脚本：harness 在原来的地址上把它们转成 JavaScript 再发出，模板里写的还是原来的名字。拿出来以后怎么加载它们，对照 `site/` 里画好的页面。
6. **对照 `site/`**：同一个地址、同样没登录、没有查询参数，上面这些都做到了，重画出来的页面应该和 `site/` 里的看起来一样。字节上可能还有差别：转义的写法（见第 1 节），以及 `site/` 的页面里脚本的地址（拿出来时可能为了在普通网站空间上能加载而改过）。拿出来以后 `site/` 就不会再变了，它是检查重画对不对的样本。
